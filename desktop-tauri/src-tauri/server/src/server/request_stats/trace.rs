use rusqlite::{params, params_from_iter, types::Value as SqlValue};
use serde_json::{json, Value};

use super::{entry_json, sql, RequestEntry, RequestStats};

fn trace_json(entry: &RequestEntry, trace_key: String) -> Value {
    let pricing = crate::server::core::model_pricing::settings();
    let mut value = entry_json(entry, &pricing);
    value["traceKey"] = Value::String(trace_key);
    value
}

impl RequestStats {
    pub fn routing_trace(
        &self,
        model: Option<&str>,
        offset: usize,
        limit: usize,
        status: &str,
        search: &str,
        bounds: Option<(i64, i64)>,
    ) -> Value {
        let model = model.unwrap_or("").trim();
        let search = search.trim();
        let limit = limit.clamp(1, 100);
        let offset = offset.min(i64::MAX as usize);
        let (start, end) = bounds.unwrap_or((0, i64::MAX));
        let status_clause = match status {
            "error" => " AND (error IS NOT NULL OR (status <> 0 AND (status < 200 OR status >= 300)))",
            "ok" => " AND status >= 200 AND status < 300 AND error IS NULL",
            "running" => " AND status = 0 AND error IS NULL",
            "switched" => " AND attempts > 1",
            "sticky" => " AND CASE WHEN json_valid(route) THEN json_extract(route, '$.stickyHit') ELSE 0 END = 1",
            _ => "",
        };
        let mut clauses = vec!["ts >= ?1 AND ts < ?2".to_string()];
        let mut base_params = vec![SqlValue::Integer(start), SqlValue::Integer(end)];
        if !model.is_empty() {
            let idx = base_params.len() + 1;
            clauses.push(format!(
                "(model = ?{idx} COLLATE NOCASE OR client_model = ?{idx} COLLATE NOCASE OR upstream_model = ?{idx} COLLATE NOCASE)"
            ));
            base_params.push(SqlValue::Text(model.to_string()));
        }
        if !search.is_empty() {
            let idx = base_params.len() + 1;
            clauses.push(format!(
                "(instr(lower(model), lower(?{idx})) > 0 OR instr(lower(client_model), lower(?{idx})) > 0 \
                 OR instr(lower(upstream_model), lower(?{idx})) > 0 OR instr(lower(id), lower(?{idx})) > 0)"
            ));
            base_params.push(SqlValue::Text(search.to_string()));
        }
        let where_clause = format!("WHERE {}{status_clause}", clauses.join(" AND "));
        let limit_idx = base_params.len() + 1;
        let offset_idx = base_params.len() + 2;
        let loaded = {
            let guard = self.guard();
            self.with_conn(&guard, |conn| {
                let query = format!(
                    "SELECT {}, row_id AS trace_key FROM requests {where_clause}
                     ORDER BY ts DESC, row_id DESC LIMIT ?{limit_idx} OFFSET ?{offset_idx}",
                    sql::REQUEST_COLUMNS
                );
                let mut page_params = base_params.clone();
                page_params.push(SqlValue::Integer(limit as i64));
                page_params.push(SqlValue::Integer(offset as i64));
                let mut stmt = conn.prepare(&query)?;
                let mut rows = stmt.query(params_from_iter(page_params.iter()))?;
                let mut entries = Vec::new();
                while let Some(row) = rows.next()? {
                    entries.push((sql::decode_request(row)?, row.get::<_, i64>("trace_key")?.to_string()));
                }
                let matched: i64 = if offset == 0 && entries.len() < limit {
                    entries.len() as i64
                } else {
                    conn.query_row(
                        &format!("SELECT COUNT(*) FROM requests {where_clause}"),
                        params_from_iter(base_params.iter()),
                        |row| row.get(0),
                    )?
                };
                Ok((matched, entries))
            })
        };
        let Some((matched, rows)) = loaded else {
            return json!({ "available": false, "entries": [], "matched": 0 });
        };
        let entries: Vec<Value> = rows.into_iter().map(|(entry, key)| trace_json(&entry, key)).collect();
        json!({ "available": true, "entries": entries, "matched": matched, "offset": offset, "limit": limit })
    }

    pub fn routing_trace_request(&self, id: &str, ts: Option<i64>) -> Option<Value> {
        let loaded = {
            let guard = self.guard();
            self.with_conn(&guard, |conn| {
                let query = format!("SELECT {}, row_id AS trace_key FROM requests WHERE id = ?1 AND (?2 IS NULL OR ts = ?2)
                    ORDER BY (status = 0) DESC, ts DESC, row_id DESC LIMIT 1", sql::REQUEST_COLUMNS);
                let mut stmt = conn.prepare(&query)?;
                let mut rows = stmt.query(params![id, ts])?;
                let Some(row) = rows.next()? else { return Ok(None) };
                Ok(Some((sql::decode_request(row)?, row.get::<_, i64>("trace_key")?.to_string())))
            })
        };
        let (entry, key) = loaded??;
        Some(trace_json(&entry, key))
    }
}
