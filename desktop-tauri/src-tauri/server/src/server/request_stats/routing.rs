//! 路由页的轻量指标与历史回放；按请求模型隔离，不把映射目标的其它请求混进来。

use rusqlite::{params, params_from_iter, types::Value as SqlValue};
use serde_json::{json, Value};

use super::{entry_json, sql, RequestStats};

impl RequestStats {
    pub fn routing_metrics(&self, model: Option<&str>) -> Value {
        let start = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0)
            .and_then(|time| time.and_local_timezone(chrono::Local).earliest())
            .map(|time| time.timestamp_millis()).unwrap_or(0);
        let model = model.unwrap_or("").trim();
        let started_at = crate::server::logging::process_started_at();
        let loaded = {
            let guard = self.guard();
            self.with_conn(&guard, |conn| {
                // 进程在今日零点之后启动时，在途行的时间必然 >= 今日零点，直接单走 idx_requests_ts；
                // 跨天运行时再补上「status = 0 AND error IS NULL AND ts >= started_at」，
                // 命中 idx_requests_status(status, ts DESC, row_id DESC)，避免扫描历史失败行。
                let time_clause = if started_at >= start {
                    "ts >= ?1"
                } else {
                    "(ts >= ?1 OR (status = 0 AND error IS NULL AND ts >= ?2))"
                };
                let (metrics_sql, metrics_params): (String, Vec<SqlValue>) = if model.is_empty() {
                    (
                        format!(
                            "SELECT COALESCE(SUM(status = 0 AND error IS NULL AND ts >= ?2), 0),
                             COALESCE(SUM(ts >= ?1 AND (status <> 0 OR error IS NOT NULL) AND is_test = 0), 0),
                             COALESCE(SUM(ts >= ?1 AND status >= 200 AND status < 300 AND error IS NULL AND is_test = 0), 0),
                             COALESCE(SUM(CASE WHEN ts >= ?1 AND status >= 200 AND status < 300 AND error IS NULL AND is_test = 0 THEN duration_ms ELSE 0 END), 0)
                             FROM requests WHERE {time_clause}"
                        ),
                        vec![SqlValue::Integer(start), SqlValue::Integer(started_at)],
                    )
                } else {
                    (
                        format!(
                            "SELECT COALESCE(SUM(status = 0 AND error IS NULL AND ts >= ?2), 0),
                             COALESCE(SUM(ts >= ?1 AND (status <> 0 OR error IS NOT NULL) AND is_test = 0), 0),
                             COALESCE(SUM(ts >= ?1 AND status >= 200 AND status < 300 AND error IS NULL AND is_test = 0), 0),
                             COALESCE(SUM(CASE WHEN ts >= ?1 AND status >= 200 AND status < 300 AND error IS NULL AND is_test = 0 THEN duration_ms ELSE 0 END), 0)
                             FROM requests WHERE {time_clause} AND COALESCE(NULLIF(client_model, ''), model) = ?3 COLLATE NOCASE"
                        ),
                        vec![
                            SqlValue::Integer(start),
                            SqlValue::Integer(started_at),
                            SqlValue::Text(model.to_string()),
                        ],
                    )
                };
                let (running, requests, successful, duration): (i64, i64, i64, i64) = conn.query_row(
                    &metrics_sql,
                    params_from_iter(metrics_params.iter()),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?;

                let mut counts = serde_json::Map::new();
                if running > 0 {
                    let (running_sql, running_params): (&str, Vec<SqlValue>) = if model.is_empty() {
                        (
                            "SELECT account_id, COUNT(*) FROM requests
                             WHERE status = 0 AND error IS NULL AND ts >= ?1 AND account_id <> ''
                             GROUP BY account_id",
                            vec![SqlValue::Integer(started_at)],
                        )
                    } else {
                        (
                            "SELECT account_id, COUNT(*) FROM requests
                             WHERE status = 0 AND error IS NULL AND ts >= ?1
                               AND COALESCE(NULLIF(client_model, ''), model) = ?2 COLLATE NOCASE
                               AND account_id <> ''
                             GROUP BY account_id",
                            vec![SqlValue::Integer(started_at), SqlValue::Text(model.to_string())],
                        )
                    };
                    let mut stmt = conn.prepare(running_sql)?;
                    let mut rows = stmt.query(params_from_iter(running_params.iter()))?;
                    while let Some(row) = rows.next()? {
                        counts.insert(row.get::<_, String>(0)?, Value::from(row.get::<_, i64>(1)?));
                    }
                }
                Ok(json!({
                    "running": running,
                    "todayRequests": requests,
                    "todaySuccessRate": if requests > 0 { Some(successful as f64 * 100.0 / requests as f64) } else { None },
                    "averageDurationMs": if successful > 0 { Some(duration / successful) } else { None },
                    "accountRunning": counts,
                }))
            })
        };
        loaded.unwrap_or_else(|| json!({ "available": false }))
    }

    pub fn routing_replays(
        &self,
        model: Option<&str>,
        offset: usize,
        limit: usize,
        status: &str,
        include_count: bool,
    ) -> Value {
        let model = model.unwrap_or("").trim();
        let limit = limit.clamp(1, 100);
        let status_clause = match status {
            "error" => " AND status <> 0 AND NOT (status >= 200 AND status < 300 AND error IS NULL)",
            "sticky" => " AND json_valid(route) AND json_extract(route, '$.stickyHit') = 1",
            _ => "",
        };
        let loaded = {
            let guard = self.guard();
            self.with_conn(&guard, |conn| {
                // 不带模型筛选时走部分索引 idx_requests_route_ts；指定模型时走 idx_requests_route_model_ts，
                // 避免 (?1 = '' OR model = ?1) 阻塞索引选择。
                let (where_clause, base_params, limit_idx, offset_idx) = if model.is_empty() {
                    (format!("route IS NOT NULL{status_clause}"), Vec::<SqlValue>::new(), 1, 2)
                } else {
                    (
                        format!("route IS NOT NULL AND model = ?1 COLLATE NOCASE{status_clause}"),
                        vec![SqlValue::Text(model.to_string())],
                        2,
                        3,
                    )
                };
                let query = format!(
                    "SELECT {} FROM requests WHERE {where_clause}
                     ORDER BY ts DESC, row_id DESC LIMIT ?{limit_idx} OFFSET ?{offset_idx}",
                    sql::REQUEST_COLUMNS,
                );
                let mut page_params = base_params.clone();
                page_params.push(SqlValue::Integer(limit as i64));
                page_params.push(SqlValue::Integer(offset.min(i64::MAX as usize) as i64));
                let mut stmt = conn.prepare(&query)?;
                let mut rows = stmt.query(params_from_iter(page_params.iter()))?;
                let pricing = crate::server::core::model_pricing::settings();
                let mut entries = Vec::new();
                while let Some(row) = rows.next()? {
                    entries.push(entry_json(&sql::decode_request(row)?, &pricing));
                }
                let matched: i64 = if !include_count || (offset == 0 && entries.len() < limit) {
                    entries.len() as i64
                } else if base_params.is_empty() {
                    conn.query_row(&format!("SELECT COUNT(*) FROM requests WHERE {where_clause}"), params![], |row| row.get(0))?
                } else {
                    conn.query_row(
                        &format!("SELECT COUNT(*) FROM requests WHERE {where_clause}"),
                        params_from_iter(base_params.iter()),
                        |row| row.get(0),
                    )?
                };
                Ok(json!({ "entries": entries, "matched": matched, "offset": offset, "limit": limit }))
            })
        };
        loaded.unwrap_or_else(|| json!({ "entries": [], "matched": 0, "available": false }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FlowQuery, NewRequestEntry, RequestSource, RequestStats, Retention, RunningProgress};
    use crate::server::db::Db;
    use serde_json::json;

    #[test]
    fn routing_flow_metrics_replays_and_trace_return_expected_results() {
        crate::server::logging::process_started_at();
        let dir = tempfile::tempdir().expect("创建临时目录");
        let db = Db::open(&dir.path().join("agent2api.db")).expect("打开临时数据库");
        let stats = RequestStats::with_db(Some(db), Retention::default);
        let now = crate::server::logging::now_ms();

        let source = RequestSource {
            client: "claude_code".into(),
            ..Default::default()
        };
        stats.record_started(
            "req-run",
            now,
            "claude-sonnet",
            "claude-sonnet",
            "claude-sonnet",
            "chat_completions",
            &source,
            false,
        );
        stats.update_running(
            "req-run",
            &RunningProgress {
                provider: "anthropic".into(),
                account_id: "acc-1".into(),
                account_name: "Account 1".into(),
                upstream_model: "claude-sonnet".into(),
                upstream_reasoning: String::new(),
                upstream_protocol: String::new(),
                downstream_request_id: String::new(),
                upstream_request_id: String::new(),
                attempts: 1,
                first_response_ms: None,
                phase: "waiting".into(),
                phase_started_at: Some(now),
                attempt_details: Vec::new(),
                route: Some(json!({ "stickyHit": false, "sessionId": "sess-1" })),
                sensitive_hits: Vec::new(),
                privacy_hits: Vec::new(),
            },
        );

        let mut done = NewRequestEntry::new("claude-sonnet", 200);
        done.id = "req-done".into();
        done.ts = Some(now - 30_000);
        done.client_model = "claude-sonnet".into();
        done.upstream_model = "claude-sonnet".into();
        done.provider = Some("anthropic".into());
        done.account_id = "acc-1".into();
        done.account_name = "Account 1".into();
        done.duration_ms = 1_200;
        done.source = source;
        done.route = json!({ "stickyHit": true, "sessionId": "sess-1" });
        stats.record(done);

        let metrics = stats.routing_metrics(Some("claude-sonnet"));
        assert_eq!(metrics["running"].as_i64(), Some(1));
        assert_eq!(metrics["todayRequests"].as_i64(), Some(1));
        assert_eq!(metrics["accountRunning"]["acc-1"].as_i64(), Some(1));

        let run_q = FlowQuery {
            model: "claude-sonnet".into(),
            minutes: 10,
            running_only: true,
            search: String::new(),
            session_search: String::new(),
            path: String::new(),
            session: String::new(),
            client: None,
            provider: String::new(),
            account: String::new(),
            activity: String::new(),
            offset: 0,
            limit: 30,
        };
        let run_flow = stats.routing_flow(&run_q, Some("requests"));
        assert_eq!(run_flow["available"].as_bool(), Some(true));
        assert_eq!(run_flow["matched"].as_i64(), Some(1));
        assert_eq!(run_flow["entries"].as_array().map(Vec::len), Some(1));

        let win_q = FlowQuery { running_only: false, ..run_q };
        let win_flow = stats.routing_flow(&win_q, Some("requests"));
        assert_eq!(win_flow["matched"].as_i64(), Some(2));
        let models_flow = stats.routing_flow(&win_q, Some("models"));
        assert_eq!(models_flow["models"].as_array().map(Vec::len), Some(1));
        let summary_flow = stats.routing_flow(&win_q, None);
        assert_eq!(summary_flow["requests"].as_i64(), Some(2));
        assert_eq!(summary_flow["running"].as_i64(), Some(1));

        let replays_all = stats.routing_replays(None, 0, 10, "", true);
        assert_eq!(replays_all["matched"].as_i64(), Some(2));
        let replays_fast = stats.routing_replays(None, 0, 1, "", false);
        assert_eq!(replays_fast["entries"].as_array().map(Vec::len), Some(1));
        assert_eq!(replays_fast["matched"].as_i64(), Some(1));
        let replays_sticky = stats.routing_replays(Some("claude-sonnet"), 0, 10, "sticky", true);
        assert_eq!(replays_sticky["matched"].as_i64(), Some(1));

        let trace = stats.routing_trace(Some("claude-sonnet"), 0, 10, "", "", None);
        assert_eq!(trace["matched"].as_i64(), Some(2));
    }
}
