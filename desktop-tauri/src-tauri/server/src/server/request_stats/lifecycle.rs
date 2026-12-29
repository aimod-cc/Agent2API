use rusqlite::{params, Connection};

use super::clock::{date_key, day_of};
use super::record::{DailyEntry, RequestEntry};
use super::{daily, fold_into_daily, sql, RequestStats, RunningProgress};

pub(super) fn add_to_daily(conn: &Connection, entry: &RequestEntry) -> rusqlite::Result<()> {
    if entry.is_test || entry.status == 0 { return Ok(()); }
    let date = date_key(day_of(entry.ts));
    let mut day = daily::select_daily_row(conn, &date)?.unwrap_or_else(|| DailyEntry::new(date));
    fold_into_daily(&mut day, entry);
    daily::upsert_daily(conn, &day)
}

/// 收尾与日报在同一个事务里完成；重复收尾不能把同一请求再累计一次。
/// 仍在本进程取消注册表中的活跃请求（如开启持续排队超过 1 小时的在途请求）予以豁免，避免误杀为 408。
pub(super) fn finish_stale(conn: &Connection, cutoff: i64, now: i64) -> rusqlite::Result<Vec<RequestEntry>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests WHERE status = 0 AND ts < ?1)", params![cutoff], |row| row.get(0),
    )?;
    if !exists { return Ok(Vec::new()); }
    super::source_backfill::backfill_sources(conn)?;
    let stale_rows: Vec<(i64, RequestEntry)> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {}, row_id FROM requests WHERE status = 0 AND ts < ?1", sql::REQUEST_COLUMNS,
        ))?;
        let rows = stmt
            .query_map(params![cutoff], |row| Ok((row.get::<_, i64>("row_id")?, sql::decode_request(row)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let mut entries = Vec::new();
    for (row_id, mut entry) in stale_rows {
        if crate::server::core::upstream::cancellation::is_active(&entry.id) {
            continue;
        }
        if sql::finish_stale_running_row(conn, row_id, now)? == 0 {
            continue;
        }
        entry.status = 408;
        entry.error = Some("网关重启或流中断，请求未能完成".to_string());
        entry.total_tokens = 0;
        entry.prompt_tokens = 0;
        entry.completion_tokens = 0;
        entry.cache_read_tokens = 0;
        entry.cache_creation_tokens = 0;
        entry.cache_creation_1h_tokens = 0;
        entry.credit = None;
        entry.cost_usd = None;
        add_to_daily(conn, &entry)?;
        entries.push(entry);
    }
    Ok(entries)
}

impl RequestStats {
    pub fn finalize_interrupted(&self, id: &str, error: &str, progress: &RunningProgress, finished_at: i64) {
        let id = id.trim();
        if id.is_empty() { return; }
        let had_running = self.take_logged_running(id);
        if !self.retention().request_log_enabled && !had_running {
            return;
        }
        let bounds = self.retention_bounds();
        let guard = self.guard();
        let finished = self.with_conn_mut(&guard, |conn| {
            let tx = conn.transaction()?;
            sql::update_running_progress(&tx, id, progress)?;
            let mut entries = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {} FROM requests WHERE id = ?1 AND status = 0", sql::REQUEST_COLUMNS,
                ))?;
                let rows = stmt.query_map(params![id], sql::decode_request)?.collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };
            sql::finish_running_request(&tx, id, error, finished_at)?;
            for entry in &mut entries {
                entry.status = 408;
                entry.error = Some(error.to_string());
                entry.total_tokens = 0;
                entry.prompt_tokens = 0;
                entry.completion_tokens = 0;
                entry.cache_read_tokens = 0;
                entry.cache_creation_tokens = 0;
                entry.cache_creation_1h_tokens = 0;
                entry.credit = None;
                entry.cost_usd = None;
                add_to_daily(&tx, entry)?;
            }
            daily::delete_daily_before(&tx, &bounds.daily_key)?;
            tx.commit()?;
            Ok(entries)
        });
        if let Some(entries) = finished {
            self.origin_daily_cache.note_recorded_many(&entries);
            crate::server::core::panel_events::notify_requests();
        }
    }
}
