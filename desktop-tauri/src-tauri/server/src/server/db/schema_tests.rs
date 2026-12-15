use super::*;

fn version(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn table_names(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn every_supported_schema_version_can_upgrade_without_losing_accounts() {
    for old in 1..=SCHEMA_VERSION {
        let conn = Connection::open_in_memory().unwrap();
        let mut cleaned = 0;
        for version in 1..=old {
            apply_version(&conn, version, &mut cleaned).unwrap();
        }
        conn.pragma_update(None, "user_version", old).unwrap();
        let data = r#"{"id":"kept","accessToken":"secret","future":{"keep":true}}"#;
        conn.execute(
            "INSERT INTO accounts(id,provider,priority,enabled,added_at,data) VALUES ('kept','workbuddy',7,1,0,?1)",
            [data],
        ).unwrap();
        migrate(&conn).unwrap();
        assert_eq!(version(&conn), SCHEMA_VERSION, "from={old}");
        let stored: String = conn
            .query_row("SELECT data FROM accounts WHERE id='kept'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(stored, data, "from={old}");
        let tables = table_names(&conn);
        migrate(&conn).unwrap();
        assert_eq!(table_names(&conn), tables, "二次升级应为空操作：from={old}");
    }
}

#[test]
fn newer_database_is_rejected_before_any_schema_or_data_change() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE future_data(value TEXT); INSERT INTO future_data VALUES ('keep');",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    let before = table_names(&conn);
    assert!(migrate(&conn).is_err());
    assert_eq!(version(&conn), SCHEMA_VERSION + 1);
    assert_eq!(table_names(&conn), before);
    assert_eq!(
        conn.query_row("SELECT value FROM future_data", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "keep"
    );
}

#[test]
fn migration_failure_does_not_advance_the_version_and_can_be_retried() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(V1_SCHEMA).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute_batch("ALTER TABLE requests RENAME TO held_requests;")
        .unwrap();
    assert!(migrate(&conn).is_err());
    assert_eq!(version(&conn), 1);
    assert!(conn.is_autocommit());
    conn.execute_batch("ALTER TABLE held_requests RENAME TO requests;")
        .unwrap();
    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);
}

#[test]
fn v39_summary_index_upgrade_covers_report_queries_and_preserves_results() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=39 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 39).unwrap();
    conn.execute_batch(
        "INSERT INTO requests (ts, model, upstream_model, status, error, is_test, origin,
                               total_tokens, cache_read_tokens, prompt_tokens, completion_tokens)
         VALUES (100, 'test', 'wire', 200, NULL, 1, 'gateway', 10, 2, 7, 3),
                (200, 'running', 'wire', 0, NULL, 0, 'gateway', 10, 2, 7, 3),
                (300, 'ok', 'wire', 200, NULL, 0, 'gateway', 10, 2, 7, 3),
                (400, 'failed', 'wire', 500, NULL, 0, 'gateway', 10, 2, 6, 4),
                (500, 'interrupted', 'wire', 200, '', 0, 'gateway', 10, 2, 5, 5),
                (600, 'local', 'wire', 201, NULL, 0, 'local_direct', 10, 2, 4, 6),
                (99, 'old', 'wire', 200, NULL, 0, 'gateway', 10, 2, 7, 3),
                (901, 'future', 'wire', 200, NULL, 0, 'gateway', 10, 2, 7, 3);",
    )
    .unwrap();

    // Keep the projection and predicates aligned with cache_report::select_summary_rows.
    let summary_sql = "SELECT ts, model, upstream_model, total_tokens, cache_read_tokens, \
                       prompt_tokens, completion_tokens, \
                       (status >= 200 AND status < 300 AND error IS NULL) \
                       FROM requests WHERE ts >= 100 AND ts <= 900 \
                       AND is_test = 0 AND status <> 0";
    let select = |sql: &str| {
        let mut rows = conn
            .prepare(sql)
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, bool>(7)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        rows.sort_unstable();
        rows
    };
    let before = select(summary_sql);
    assert_eq!(
        before,
        [(300, 3, true), (400, 4, false), (500, 5, false), (600, 6, true)]
    );

    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);
    assert_eq!(select(summary_sql), before);
    for (origin_clause, expected, expected_cache) in [
        ("", before.clone(), (8, 22)),
        (" AND origin = 'gateway'", before[..3].to_vec(), (6, 18)),
        (" AND origin = 'local_direct'", before[3..].to_vec(), (2, 4)),
    ] {
        let sql = format!("{summary_sql}{origin_clause}");
        assert_eq!(select(&sql), expected);
        // The cache-window aggregate also runs under the shared database lock.
        let cache_sql = format!(
            "SELECT COALESCE(SUM(CASE WHEN ts >= 300 THEN cache_read_tokens END), 0), \
             COALESCE(SUM(CASE WHEN ts >= 300 THEN prompt_tokens END), 0) \
             FROM requests WHERE ts >= 100 AND ts <= 900 AND is_test = 0{origin_clause}"
        );
        let cache: (i64, i64) = conn
            .query_row(&cache_sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        assert_eq!(cache, expected_cache);
        let speed_summary_sql = format!(
            "SELECT ts, model, upstream_model, total_tokens, cache_read_tokens, \
             prompt_tokens, completion_tokens, \
             (status >= 200 AND status < 300 AND error IS NULL), \
             origin, is_stream, decode_tokens, decode_ms, decode_status, duration_ms, first_response_ms \
             FROM requests WHERE ts >= 100 AND ts <= 900 \
             AND is_test = 0 AND status <> 0{origin_clause}"
        );
        for query in [&sql, &speed_summary_sql, &cache_sql] {
            let plan: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map([], |row| row.get(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(
                plan.iter()
                    .any(|step| step.contains("USING COVERING INDEX idx_requests_summary")),
                "query={query}, plan={plan:?}"
            );
        }
    }
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM requests", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 8);
}

#[test]
fn v36_migrates_local_direct_antigravity_requests_and_daily_provider_stats() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=35 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 35).unwrap();

    conn.execute(
        "INSERT INTO requests (id, ts, model, account_id, account_name, status, provider, client, origin) \
         VALUES ('req-ld-1', 1760000000000, 'gemini-4-neon', 'local-direct', '本机直连', 200, 'local-direct', 'Antigravity', 'local_direct')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO local_direct_refs (request_id, agent_id, root_kind, source_key, ts) \
         VALUES ('req-ld-1', 'antigravity', 'desktop', 'k-1', 1760000000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO requests (id, ts, model, account_id, account_name, status, provider, client, origin) \
         VALUES ('req-ld-2', 1760000001000, 'gemini-4-neon', 'local-direct:antigravity:custom@example.com', '我的号', 200, 'local-direct', 'Antigravity', 'local_direct')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO local_direct_refs (request_id, agent_id, root_kind, source_key, ts) \
         VALUES ('req-ld-2', 'antigravity', 'cli', 'k-2', 1760000001000)",
        [],
    )
    .unwrap();

    let daily_stats = serde_json::json!([
        {"provider": "antigravity", "requests": 2, "successful": 2, "tokens": 100, "costUsd": 0.1, "unpricedRequests": 0},
        {"provider": "local-direct", "requests": 3, "successful": 3, "tokens": 250, "costUsd": 0.25, "unpricedRequests": 1}
    ])
    .to_string();
    conn.execute(
        "INSERT INTO request_daily (date, requests, successful, tokens, provider_stats) \
         VALUES ('2026-11-26', 5, 5, 350, ?1)",
        [daily_stats],
    )
    .unwrap();

    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);

    let (p1, aid1, aname1): (String, String, String) = conn
        .query_row(
            "SELECT provider, account_id, account_name FROM requests WHERE id='req-ld-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(p1, "antigravity");
    assert_eq!(aid1, "local-direct:antigravity:desktop");
    assert_eq!(aname1, "桌面版");

    let (p2, aid2, aname2): (String, String, String) = conn
        .query_row(
            "SELECT provider, account_id, account_name FROM requests WHERE id='req-ld-2'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(p2, "antigravity");
    assert_eq!(aid2, "local-direct:antigravity:custom@example.com");
    assert_eq!(aname2, "我的号");

    let merged_raw: String = conn
        .query_row(
            "SELECT provider_stats FROM request_daily WHERE date='2026-11-26'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let merged: Vec<serde_json::Value> = serde_json::from_str(&merged_raw).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0]["provider"], "antigravity");
    assert_eq!(merged[0]["requests"], 5);
    assert_eq!(merged[0]["successful"], 5);
    assert_eq!(merged[0]["tokens"], 350);
    assert_eq!(merged[0]["unpricedRequests"], 1);
}

#[test]
fn v40_to_v41_indexes_cover_checkin_requests_and_key_usage_queries() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=40 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 40).unwrap();

    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);

    let explain = |sql: &str| -> Vec<String> {
        conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };

    let checkin_provider = explain(
        "SELECT row_id FROM checkin_records WHERE provider = 'workbuddy' ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        checkin_provider.iter().any(|s| s.contains("idx_checkin_records_provider_ts")),
        "plan={checkin_provider:?}"
    );

    let checkin_outcome = explain(
        "SELECT row_id FROM checkin_records WHERE outcome = 'failed' ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        checkin_outcome.iter().any(|s| s.contains("idx_checkin_records_outcome_ts")),
        "plan={checkin_outcome:?}"
    );

    let checkin_source = explain(
        "SELECT row_id FROM checkin_records WHERE source = 'schedule' ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        checkin_source.iter().any(|s| s.contains("idx_checkin_records_source_ts")),
        "plan={checkin_source:?}"
    );

    let req_provider = explain(
        "SELECT row_id FROM requests WHERE provider = 'workbuddy' ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        req_provider.iter().any(|s| s.contains("idx_requests_provider_ts")),
        "plan={req_provider:?}"
    );

    let key_usage_all = explain(
        "SELECT key_id, COALESCE(SUM(CASE WHEN ts >= 100 AND ts < 200 THEN tokens ELSE 0 END), 0), \
         COALESCE(SUM(requests), 0) FROM api_key_usage_events GROUP BY key_id",
    );
    assert!(
        key_usage_all
            .iter()
            .any(|s| s.contains("USING COVERING INDEX idx_api_key_usage_events_key_ts")),
        "plan={key_usage_all:?}"
    );

    let key_usage_one = explain(
        "SELECT COALESCE(SUM(tokens), 0), COALESCE(SUM(requests), 0) \
         FROM api_key_usage_events WHERE key_id = 'k1'",
    );
    assert!(
        key_usage_one
            .iter()
            .any(|s| s.contains("USING COVERING INDEX idx_api_key_usage_events_key_ts")),
        "plan={key_usage_one:?}"
    );

    let flow_running = explain(
        "SELECT row_id FROM requests WHERE status = 0 AND error IS NULL AND ts >= 1000 \
         ORDER BY ts DESC, row_id DESC LIMIT 100",
    );
    assert!(
        flow_running.iter().any(|s| s.contains("idx_requests_status"))
            && !flow_running.iter().any(|s| s.contains("TEMP B-TREE")),
        "plan={flow_running:?}"
    );

    let flow_window = explain(
        "SELECT row_id FROM requests WHERE (status <> 0 OR error IS NOT NULL) \
         AND (ts + CASE WHEN duration_ms > 0 THEN duration_ms ELSE 0 END) >= 1000",
    );
    assert!(
        flow_window.iter().any(|s| s.contains("idx_requests_finished_ts")),
        "plan={flow_window:?}"
    );

    let replays_all = explain(
        "SELECT row_id FROM requests WHERE route IS NOT NULL ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        replays_all.iter().any(|s| s.contains("idx_requests_route_ts")),
        "plan={replays_all:?}"
    );

    let replays_model = explain(
        "SELECT row_id FROM requests WHERE route IS NOT NULL AND model = 'claude-sonnet' COLLATE NOCASE \
         ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        replays_model.iter().any(|s| s.contains("idx_requests_route_model_ts")),
        "plan={replays_model:?}"
    );
}

#[test]
fn v42_to_v43_indexes_cover_million_logs_and_requests() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=42 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 42).unwrap();

    // 插入一条旧版例行日志与一条异常插件日志，验证 v43 一次性回填 routine 与索引命中。
    conn.execute(
        "INSERT INTO logs (id, ts, level, category, message, data) \
         VALUES (1, 1700000001000, 'info', 'server', '[LocalDirect] 已导入 3 条本机直连请求', NULL), \
                (2, 1700000002000, 'error', 'account', '余额查询超时', '{\"provider\":\"workbuddy\"}')",
        [],
    )
    .unwrap();

    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);

    let routine1: i64 = conn
        .query_row("SELECT routine FROM logs WHERE id = 1", [], |row| row.get(0))
        .unwrap();
    let routine2: i64 = conn
        .query_row("SELECT routine FROM logs WHERE id = 2", [], |row| row.get(0))
        .unwrap();
    assert_eq!(routine1, 1);
    assert_eq!(routine2, 0);

    let explain = |sql: &str| -> Vec<String> {
        conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };

    let logs_important = explain(
        "SELECT id FROM logs WHERE level <> 'debug' AND routine = 0 ORDER BY id DESC LIMIT 50",
    );
    assert!(
        logs_important.iter().any(|s| s.contains("idx_logs_important_id")),
        "plan={logs_important:?}"
    );

    let logs_stats = explain("SELECT level, category, COUNT(*) FROM logs GROUP BY level, category");
    assert!(
        logs_stats
            .iter()
            .any(|s| s.contains("idx_logs_level_category_routine")),
        "plan={logs_stats:?}"
    );

    let logs_important_error = explain(
        "SELECT id FROM logs WHERE level <> 'debug' AND routine = 0 AND level = 'error' ORDER BY id DESC LIMIT 50",
    );
    assert!(
        logs_important_error
            .iter()
            .any(|s| s.contains("idx_logs_important_level_id")),
        "plan={logs_important_error:?}"
    );

    let req_running = explain("SELECT COUNT(*) FROM requests WHERE status = 0");
    assert!(
        req_running.iter().any(|s| s.contains("idx_requests_status")),
        "plan={req_running:?}"
    );

    let req_ok = explain(
        "SELECT row_id FROM requests WHERE status >= 200 AND status < 300 AND error IS NULL ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        req_ok.iter().any(|s| s.contains("idx_requests_ok_ts"))
            && !req_ok.iter().any(|s| s.contains("TEMP B-TREE")),
        "plan={req_ok:?}"
    );

    let req_failed = explain(
        "SELECT row_id FROM requests WHERE status <> 0 AND (status < 200 OR status >= 300 OR error IS NOT NULL) ORDER BY ts DESC, row_id DESC LIMIT 50",
    );
    assert!(
        req_failed.iter().any(|s| s.contains("idx_requests_failed_ts"))
            && !req_failed.iter().any(|s| s.contains("TEMP B-TREE")),
        "plan={req_failed:?}"
    );

    let req_non_stream = explain(
        "SELECT COUNT(*) FROM requests WHERE is_stream = 0 AND ts >= 1700000000000 AND ts < 1700001000000",
    );
    assert!(
        req_non_stream
            .iter()
            .any(|s| s.contains("idx_requests_non_stream_ts")),
        "plan={req_non_stream:?}"
    );
}

#[test]
fn v43_to_v44_adds_decode_status_preserving_existing_rows() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=43 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 43).unwrap();
    conn.execute(
        "INSERT INTO requests (ts, model, status, decode_tokens, decode_ms) \
         VALUES (1700000001000, 'deepseek-v4.1-flash', 200, 120, 600)",
        [],
    )
    .unwrap();

    migrate(&conn).unwrap();
    assert_eq!(version(&conn), SCHEMA_VERSION);

    let (tokens, ms, status): (Option<i64>, Option<i64>, String) = conn
        .query_row(
            "SELECT decode_tokens, decode_ms, decode_status FROM requests WHERE ts = 1700000001000",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(tokens, Some(120));
    assert_eq!(ms, Some(600));
    assert_eq!(status, "");
}


#[test]
fn v49_provider_media_tasks_schema_enforces_durable_task_invariants() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=48 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    apply_version(&conn, 49, &mut cleaned).unwrap();

    conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id, provider_id, account_id, media_kind, status, request_json,
          request_digest, created_at, updated_at)
         VALUES ('task-1','muse','account-1','video','queued','{}','digest',1,1)",
        [],
    ).unwrap();

    // The same provider idempotency key cannot create a second upstream job.
    conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id, provider_id, account_id, media_kind, status, request_json,
          request_digest, idempotency_key, created_at, updated_at)
         VALUES ('task-2','muse','account-1','video','queued','{}','digest','idem-1',1,1)",
        [],
    ).unwrap();
    assert!(conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id, provider_id, account_id, media_kind, status, request_json,
          request_digest, idempotency_key, created_at, updated_at)
         VALUES ('task-3','muse','account-1','video','queued','{}','digest','idem-1',1,1)",
        [],
    ).is_err());

    assert!(conn.execute(
        "UPDATE provider_media_tasks SET status='completed' WHERE task_id='task-1'",
        [],
    ).is_ok());
    assert!(conn.execute(
        "UPDATE provider_media_tasks SET status='processing' WHERE task_id='task-1'",
        [],
    ).is_ok());
    // Monotonic terminal-state enforcement is performed by the task store CAS layer;
    // the schema keeps the allowed state vocabulary closed.
    assert!(conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id, provider_id, account_id, media_kind, status, request_json,
          request_digest, created_at, updated_at)
         VALUES ('bad','muse','account-1','video','unknown','{}','digest',1,1)",
        [],
    ).is_err());

    conn.execute(
        "INSERT INTO provider_media_resources
         (resource_id, task_id, media_kind, mime_type, state, storage_key,
          max_bytes, next_offset, revision, created_at, updated_at)
         VALUES ('res-1','task-1','video','video/mp4','writing','opaque-key',1024,0,0,1,1)",
        [],
    ).unwrap();
    assert!(conn.execute(
        "INSERT INTO provider_media_resources
         (resource_id, task_id, media_kind, mime_type, state, storage_key,
          max_bytes, next_offset, revision, created_at, updated_at)
         VALUES ('res-2','task-1','image','video/mp4','writing','opaque-key-2',1024,0,0,1,1)",
        [],
    ).is_err());
}

#[test]
fn v50_api_key_owner_migration_scopes_idempotency_without_reassigning_legacy_tasks() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=49 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id,provider_id,account_id,media_kind,status,request_json,request_digest,idempotency_key,created_at,updated_at)
         VALUES ('legacy','muse','acct','video','queued','{}','legacy-digest','same-key',1,1)",
        [],
    ).unwrap();
    apply_version(&conn, 50, &mut cleaned).unwrap();

    let legacy_owner: Option<String> = conn.query_row(
        "SELECT api_key_id FROM provider_media_tasks WHERE task_id='legacy'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(legacy_owner, None);

    for (task_id, owner) in [("key-a", "owner-a"), ("key-b", "owner-b")] {
        conn.execute(
            "INSERT INTO provider_media_tasks
             (task_id,provider_id,account_id,media_kind,status,request_json,request_digest,idempotency_key,created_at,updated_at,api_key_id)
             VALUES (?1,'muse','acct','video','queued','{}','digest','same-key',2,2,?2)",
            rusqlite::params![task_id, owner],
        ).unwrap();
    }
    assert!(conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id,provider_id,account_id,media_kind,status,request_json,request_digest,idempotency_key,created_at,updated_at,api_key_id)
         VALUES ('duplicate','muse','acct','video','queued','{}','digest','same-key',3,3,'owner-a')",
        [],
    ).is_err());
}

#[test]
fn schema_v50_upgrade_is_idempotent_and_preserves_existing_tasks_and_unowned_legacy_rows() {
    let conn = Connection::open_in_memory().unwrap();
    let mut cleaned = 0;
    for v in 1..=49 {
        apply_version(&conn, v, &mut cleaned).unwrap();
    }
    conn.pragma_update(None, "user_version", 49).unwrap();
    conn.execute(
        "INSERT INTO provider_media_tasks
         (task_id, provider_id, account_id, media_kind, status, request_json,
          request_digest, created_at, updated_at)
         VALUES ('kept','muse','account-1','video','processing','{}','digest',1,2)",
        [],
    ).unwrap();
    migrate(&conn).unwrap();
    assert_eq!(version(&conn), 51);
    // v51 widens the status CHECK for the durable 'submitting' claim while
    // preserving every existing row (the legacy 'processing' task above).
    let schema_sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='provider_media_tasks'",
        [], |row| row.get(0),
    ).unwrap();
    assert!(schema_sql.contains("'submitting'"));
    let preserved: i64 = conn.query_row(
        "SELECT COUNT(*) FROM provider_media_tasks WHERE task_id='kept'", [], |row| row.get(0),
    ).unwrap();
    assert_eq!(preserved, 1);
    let owner: Option<String> = conn.query_row(
        "SELECT api_key_id FROM provider_media_tasks WHERE task_id='kept'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(owner, None);
    let status: String = conn.query_row(
        "SELECT status FROM provider_media_tasks WHERE task_id='kept'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(status, "processing");
}
