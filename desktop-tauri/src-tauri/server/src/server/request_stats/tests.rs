use super::{
    ApiKeyIdentity, AttemptDetail, NewRequestEntry, PrivacyHit, RequestQuery, RequestSource,
    RequestStats, Retention, RetryEvent, SensitiveHit,
};
use crate::server::db::Db;
use serde_json::{json, Value};

fn temp_stats() -> (tempfile::TempDir, RequestStats) {
    crate::server::logging::process_started_at();
    let dir = tempfile::tempdir().expect("应当能创建临时目录");
    let db = Db::open(&dir.path().join("agent2api.db")).expect("应当能创建临时数据库");
    (dir, RequestStats::with_db(Some(db), Retention::default))
}

fn source(client: &str, key: &str) -> RequestSource {
    RequestSource {
        client: client.into(),
        api_key: ApiKeyIdentity::from_filter(key).expect("合法的密钥筛选标识"),
        ..Default::default()
    }
}

fn entry(id: &str, ts: i64) -> NewRequestEntry {
    let mut entry = NewRequestEntry::new("public-model", 200);
    entry.id = id.into();
    entry.ts = Some(ts);
    entry.provider = Some("test-provider".into());
    entry.upstream_model = "wire-model".into();
    entry.source = source("zcode", "key:a");
    entry.prompt_tokens = 8;
    entry.completion_tokens = 2;
    entry.total_tokens = 10;
    entry
}

fn ids(stats: &RequestStats, query: RequestQuery) -> Vec<String> {
    let page = stats.query_requests(&query);
    let rows = page["entries"].as_array().expect("请求记录应为数组");
    rows.iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect()
}

fn seed() -> (tempfile::TempDir, RequestStats, i64) {
    let (dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    stats.record(entry("ok", now));
    let mut test = entry("test", now);
    test.is_test = true;
    stats.record(test);
    stats.record_started(
        "running",
        now,
        "public-model",
        "public-model",
        "",
        "chat_completions",
        &source("zcode", "key:a"),
        false,
    );
    let mut failed = entry("failed", now);
    failed.error = Some("回答中途断开".into());
    failed.source = source("codex", "env");
    stats.record(failed);
    let mut unknown = entry("unknown", now);
    unknown.source = RequestSource::default();
    unknown.provider = Some("other-provider".into());
    stats.record(unknown);
    (dir, stats, now)
}

#[test]
fn default_query_keeps_test_running_and_completed_rows() {
    let (_dir, stats, _) = seed();
    let page = stats.query_requests(&RequestQuery::default());
    assert_eq!(page["total"], 5);
    assert_eq!(page["matched"], 5);
    assert_eq!(page["running"], 1);
    assert_eq!(
        ids(&stats, RequestQuery::default()),
        ["unknown", "failed", "running", "test", "ok"]
    );
}

#[test]
fn client_filter_distinguishes_missing_identity_from_no_filter() {
    let (_dir, stats, _) = seed();
    for (client, expected) in [
        ("zcode", vec!["running", "test", "ok"]),
        ("codex", vec!["failed"]),
        ("", vec!["unknown"]),
    ] {
        assert_eq!(
            ids(
                &stats,
                RequestQuery {
                    client: Some(client.into()),
                    ..Default::default()
                }
            ),
            expected
        );
    }
}

#[test]
fn api_key_filters_distinguish_managed_environment_anonymous_and_unknown() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    for (i, key) in ["key:a", "key:b", "env", "none", "unknown"]
        .iter()
        .enumerate()
    {
        let mut item = entry(key, now + i as i64);
        item.source = source("zcode", key);
        stats.record(item);
    }
    for key in ["key:a", "key:b", "env", "none", "unknown"] {
        assert_eq!(
            ids(
                &stats,
                RequestQuery {
                    api_key: Some(key.into()),
                    ..Default::default()
                }
            ),
            [key]
        );
    }
}

#[test]
fn production_and_completed_filters_work_independently_and_together() {
    let (_dir, stats, _) = seed();
    assert_eq!(
        ids(
            &stats,
            RequestQuery {
                production_only: true,
                ..Default::default()
            }
        ),
        ["unknown", "failed", "running", "ok"]
    );
    assert_eq!(
        ids(
            &stats,
            RequestQuery {
                completed_only: true,
                ..Default::default()
            }
        ),
        ["unknown", "failed", "test", "ok"]
    );
    let query = RequestQuery {
        production_only: true,
        completed_only: true,
        ..Default::default()
    };
    let page = stats.query_requests(&query);
    assert_eq!(page["total"], 5);
    assert_eq!(page["matched"], 3);
    assert_eq!(page["running"], 0);
    assert_eq!(ids(&stats, query), ["unknown", "failed", "ok"]);
}

#[test]
fn all_filters_compose_without_losing_the_new_fields() {
    let (_dir, stats, now) = seed();
    let query = RequestQuery {
        offset: 0,
        limit: Some(1),
        model: Some("wire-model".into()),
        provider: Some("test-provider".into()),
        client: Some("zcode".into()),
        client_ip: None,
        api_key: Some("key:a".into()),
        production_only: true,
        completed_only: true,
        status: Some("ok".into()),
        start: Some(now),
        end: Some(now + 5),
        origin: None,
        stream: None,
        event: None,
        list_only: false,
        summary_mode: super::SummaryMode::Full,
    };
    let page = stats.query_requests(&query);
    assert_eq!(page["total"], 5);
    assert_eq!(page["matched"], 1);
    assert_eq!(page["running"], 0);
    assert_eq!(ids(&stats, query), ["ok"]);
}

#[test]
fn success_error_and_running_filters_match_the_displayed_state() {
    let (_dir, stats, _) = seed();
    for (status, expected) in [
        ("ok", vec!["unknown", "test", "ok"]),
        ("error", vec!["failed"]),
        ("running", vec!["running"]),
    ] {
        assert_eq!(
            ids(
                &stats,
                RequestQuery {
                    status: Some(status.into()),
                    ..Default::default()
                }
            ),
            expected
        );
    }
}

#[test]
fn model_filter_matches_both_public_and_upstream_names() {
    let (_dir, stats, _) = seed();
    let query = |model: &str| RequestQuery {
        model: Some(model.into()),
        completed_only: true,
        ..Default::default()
    };
    assert_eq!(
        ids(&stats, query("public-model")),
        ids(&stats, query("wire-model"))
    );
    assert!(ids(&stats, query("unrelated-model")).is_empty());
}

#[test]
fn time_range_is_start_inclusive_and_end_exclusive() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    for (id, ts) in [
        ("before", now - 3),
        ("start", now - 2),
        ("inside", now - 1),
        ("end", now),
    ] {
        stats.record(entry(id, ts));
    }
    assert_eq!(
        ids(
            &stats,
            RequestQuery {
                start: Some(now - 2),
                end: Some(now),
                ..Default::default()
            }
        ),
        ["inside", "start"]
    );
}

#[test]
fn pagination_is_stable_for_equal_timestamps_and_preserves_counts() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    for id in ["first", "second", "third"] {
        stats.record(entry(id, now));
    }
    assert_eq!(
        ids(
            &stats,
            RequestQuery {
                offset: 1,
                limit: Some(1),
                ..Default::default()
            }
        ),
        ["second"]
    );
    assert_eq!(
        ids(
            &stats,
            RequestQuery {
                limit: Some(0),
                ..Default::default()
            }
        ),
        ["third"]
    );
    let page = stats.query_requests(&RequestQuery {
        offset: 9,
        ..Default::default()
    });
    assert_eq!(page["entries"], json!([]));
    assert_eq!(page["matched"], 3);
}

#[test]
fn finishing_a_running_request_reuses_the_row_and_is_idempotent() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    let item = entry("same-request", now);
    stats.record_started(
        &item.id,
        now,
        &item.model,
        &item.model,
        "",
        "chat_completions",
        &item.source,
        false,
    );
    stats.record_started(
        &item.id,
        now,
        &item.model,
        &item.model,
        "",
        "chat_completions",
        &item.source,
        false,
    );
    let started = stats.query_requests(&RequestQuery::default());
    assert_eq!(started["total"], 1);
    assert_eq!(started["running"], 1);
    stats.record(item.clone());
    stats.record(item);
    let page = stats.query_requests(&RequestQuery::default());
    assert_eq!(page["total"], 1);
    assert_eq!(page["running"], 0);
    assert_eq!(page["entries"][0]["totalTokens"], 10);
    let summary = stats.usage_summary("all", None, None, None, None);
    assert_eq!(summary["overview"]["requests"], 1);
    assert_eq!(summary["overview"]["tokens"], 10);
}

#[test]
fn model_tests_and_running_requests_do_not_inflate_usage_reports() {
    let (_dir, stats, _) = seed();
    let summary = stats.usage_summary("all", None, None, None, None);
    assert_eq!(summary["overview"]["requests"], 3);
    assert_eq!(summary["overview"]["successful"], 2);
    assert_eq!(summary["overview"]["tokens"], 20);
}

#[test]
fn client_detail_returns_api_keys_and_models() {
    let (_dir, stats, _) = seed();
    let zcode = stats.usage_summary("all", None, None, Some("zcode"), None);
    let detail = &zcode["clientDetail"];
    assert_eq!(detail["id"], "zcode");
    assert_eq!(detail["requests"], 1);
    assert_eq!(detail["totalTokens"], 10);
    assert_eq!(detail["apiKeysComplete"], true);
    assert_eq!(detail["modelsComplete"], true);
    assert_eq!(detail["apiKeys"][0]["filterValue"], "key:a");
    assert_eq!(detail["models"][0]["model"], "wire-model");

    let unknown = stats.usage_summary("all", None, None, Some(""), None);
    assert_eq!(unknown["clientDetail"]["id"], "");
    assert_eq!(unknown["clientDetail"]["requests"], 1);
    assert_eq!(unknown["clientDetail"]["apiKeys"][0]["filterValue"], "unknown");
    assert_eq!(unknown["clientDetail"]["models"][0]["model"], "wire-model");
}

#[test]
fn failed_rows_clear_usage_but_keep_failure_and_first_response() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    for (id, status, error) in [
        ("http-error", 429, None),
        ("stream-error", 200, Some("中途断流".to_string())),
    ] {
        let mut item = entry(id, now);
        item.status = status;
        item.error = error.clone();
        item.cache_read_tokens = 4;
        item.credit = Some(1.5);
        item.first_response_ms = Some(12);
        stats.record(item);
    }
    let page = stats.query_requests(&RequestQuery::default());
    for row in page["entries"].as_array().unwrap() {
        for field in [
            "promptTokens",
            "completionTokens",
            "totalTokens",
            "cacheReadTokens",
        ] {
            assert_eq!(row[field], 0);
        }
        assert!(row["credit"].is_null());
        assert_eq!(row["firstResponseMs"], 12);
    }
    assert_eq!(page["entries"][0]["error"], "中途断流");
}

#[test]
fn missing_database_returns_the_same_empty_query_shape() {
    let stats = RequestStats::with_db(None, Retention::default);
    let page: Value = stats.query_requests(&RequestQuery::default());
    assert_eq!(
        page,
        json!({
            "entries": [],
            "total": 0,
            "matched": 0,
            "running": 0,
            "currency": "usd",
            "exchangeRate": 7.2,
            "requestLogEnabled": true
        })
    );
}

#[test]
fn usage_summary_accounts_include_provider_for_local_direct_and_legacy_daily_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("agent2api.db")).unwrap();
    let stats = RequestStats::with_db(Some(db.clone()), Retention::default);
    let now = crate::server::logging::now_ms();
    let today = super::clock::date_key(super::clock::day_of(now));

    // 1. 新写入的 Antigravity 本机直连请求，汇总直接带上 provider / providerLabel
    let mut local_ag = entry("ag-local-1", now);
    local_ag.provider = Some("antigravity".to_string());
    local_ag.account_id = "local-direct:antigravity:user@gmail.com".to_string();
    local_ag.account_name = "user@gmail.com".to_string();
    local_ag.origin = "local_direct".to_string();
    stats.record(local_ag);

    // 2. 模拟历史日报 JSON（没有 provider 字段）：包含 local-direct 账号、已删除/隐藏网关账号、未知账号
    let mut gw_ag = entry("ag-gw-1", now - 1000);
    gw_ag.provider = Some("antigravity".to_string());
    gw_ag.account_id = "acc-ag-hidden".to_string();
    gw_ag.account_name = "Hidden AG".to_string();
    stats.record(gw_ag);

    let legacy_daily_accounts = json!([
        {
            "accountId": "local-direct:antigravity:user@gmail.com",
            "accountName": "user@gmail.com",
            "requests": 1,
            "successful": 1,
            "tokens": 100
        },
        {
            "accountId": "acc-ag-hidden",
            "accountName": "Hidden AG",
            "requests": 1,
            "successful": 1,
            "tokens": 50
        },
        {
            "accountId": "",
            "accountName": "",
            "requests": 1,
            "successful": 1,
            "tokens": 10
        }
    ])
    .to_string();
    db.with_mut(|conn| {
        conn.execute(
            "UPDATE request_daily SET account_stats = ?1, requests = 3, successful = 3, tokens = 160 WHERE date = ?2",
            rusqlite::params![legacy_daily_accounts, today],
        )
    })
    .unwrap()
    .unwrap();

    let summary = stats.usage_summary("all", None, None, None, None);
    let accounts = summary["accounts"].as_array().unwrap();
    let find = |id: &str| accounts.iter().find(|row| row["id"] == id).unwrap();

    let local_row = find("local-direct:antigravity:user@gmail.com");
    assert_eq!(local_row["provider"], "antigravity");
    assert_eq!(local_row["providerLabel"], "Antigravity");

    let hidden_row = find("acc-ag-hidden");
    assert_eq!(hidden_row["provider"], "antigravity");
    assert_eq!(hidden_row["providerLabel"], "Antigravity");

    let unknown_row = find("");
    assert!(unknown_row.get("provider").is_none());
    assert!(unknown_row.get("providerLabel").is_none());
}

// ─── 模型名的长度上限、日报模型维度的上限 ─────────────────────

/// 与 [`temp_stats`] 相同，但把库句柄一并交出：要直接断言**落库的聚合行**的用例用。
fn temp_stats_with_db() -> (tempfile::TempDir, Db, RequestStats) {
    crate::server::logging::process_started_at();
    let dir = tempfile::tempdir().expect("应当能创建临时目录");
    let db = Db::open(&dir.path().join("agent2api.db")).expect("应当能创建临时数据库");
    let stats = RequestStats::with_db(Some(db.clone()), Retention::default);
    (dir, db, stats)
}

/// 记 `count` 条模型名各不相同的请求，全部落在同一时刻（返回那个时刻）。
///
/// `upstream_model` 清空：统计键回落到明细的 `model` —— 转发前就失败的请求就是这种行，
/// 模型名完全来自请求体。
fn record_models(stats: &RequestStats, name_of: impl Fn(usize) -> String, count: usize) -> i64 {
    let now = crate::server::logging::now_ms();
    for index in 0..count {
        let mut item = entry(&format!("distinct-{index}"), now);
        item.model = name_of(index);
        item.upstream_model = String::new();
        stats.record(item);
    }
    now
}

/// 读某一天（由时刻定出）聚合行的一个标量列；`select` 是只带一个 `?1` 日期参数的查询。
fn daily_scalar<T: rusqlite::types::FromSql>(db: &Db, day_ts: i64, select: &str) -> T {
    let date = super::clock::date_key(super::clock::day_of(day_ts));
    db.with(|conn| conn.query_row(select, rusqlite::params![date], |row| row.get(0)))
        .expect("统计库应当可用")
        .expect("当天的聚合行应当存在")
}

#[test]
fn model_length_is_clamped_before_storage() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    // 多字节字符：按**字符数**截到上限，不能按字节切在字符中间
    let over_limit = "长".repeat(300);
    let mut item = entry("too-long", now);
    item.model = over_limit.clone();
    item.client_model = over_limit.clone();
    item.upstream_model = over_limit.clone();
    stats.record(item);
    let page = stats.query_requests(&RequestQuery::default());
    let row = &page["entries"][0];
    for field in ["model", "clientModel", "upstreamModel"] {
        let stored = row[field].as_str().expect("三个模型名列都应当是字符串");
        assert_eq!(stored.chars().count(), 256, "{field} 入库前应截到 256 个字符");
        assert!(over_limit.starts_with(stored), "{field} 应保留名字的开头");
    }
}

#[test]
fn model_length_at_limit_is_stored_unchanged() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    let at_limit = "m".repeat(256);
    let mut item = entry("at-limit", now);
    item.model = at_limit.clone();
    item.client_model = at_limit.clone();
    item.upstream_model = at_limit.clone();
    stats.record(item);
    let page = stats.query_requests(&RequestQuery::default());
    let row = &page["entries"][0];
    for field in ["model", "clientModel", "upstreamModel"] {
        assert_eq!(row[field], at_limit, "{field} 恰好 256 个字符应原样入库");
    }
}

#[test]
fn model_length_daily_model_entries_are_capped() {
    let (_dir, stats) = temp_stats();
    record_models(&stats, |index| format!("model-{index}"), 201);
    let summary = stats.usage_summary("all", None, None, None, None);
    let models = summary["models"].as_array().expect("模型用量应为数组");
    // 模型维度最多 200 个条目；第 201 个模型的那次请求记到「其他」
    assert!(
        models.len() <= 201,
        "模型用量有 {} 行，超过 200 个模型加「其他」",
        models.len()
    );
    let other = models
        .iter()
        .find(|row| row["model"] == "其他")
        .expect("超出上限的模型应归入「其他」");
    assert_eq!(other["requests"], 1);
    // 归并只改分组、不改总量
    let requests: i64 = models.iter().map(|row| row["requests"].as_i64().unwrap_or(0)).sum();
    assert_eq!(requests, summary["overview"]["requests"].as_i64().unwrap_or(0));
}

#[test]
fn model_length_daily_model_entries_at_cap_are_kept() {
    let (_dir, stats) = temp_stats();
    record_models(&stats, |index| format!("model-{index}"), 200);
    let summary = stats.usage_summary("all", None, None, None, None);
    let models = summary["models"].as_array().expect("模型用量应为数组");
    assert_eq!(models.len(), 200, "恰好 200 个模型应各占一行");
    assert!(
        models.iter().all(|row| row["model"] != "其他"),
        "没超上限就不该出现「其他」"
    );
}

#[test]
fn model_length_daily_model_bytes_are_capped() {
    let (_dir, db, stats) = temp_stats_with_db();
    // 每个名字 256 个汉字（768 字节，仍在长度上限内）：条数远没到 200，字节却早已超预算
    let now = record_models(&stats, |index| format!("{}{index:03}", "宽".repeat(253)), 120);
    let bytes: i64 = daily_scalar(
        &db,
        now,
        "SELECT length(CAST(model_tokens AS BLOB)) FROM request_daily WHERE date = ?1",
    );
    assert!(bytes as usize <= 64 * 1024, "model_tokens 落库 {bytes} 字节，超过 64 KiB 预算");
}

#[test]
fn model_length_daily_key_models_are_capped() {
    let (_dir, db, stats) = temp_stats_with_db();
    let now = record_models(&stats, |index| format!("model-{index}"), 201);
    let raw: String = daily_scalar(&db, now, "SELECT api_key_stats FROM request_daily WHERE date = ?1");
    let keys: Vec<Value> = serde_json::from_str(&raw).expect("api_key_stats 应是 JSON 数组");
    let models = keys[0]["models"].as_array().expect("每把 Key 应带模型分表");
    assert!(models.len() <= 201, "单把 Key 的模型分表有 {} 个条目", models.len());
    let other = models
        .iter()
        .find(|row| row["model"] == "其他")
        .expect("超出上限的模型应归入「其他」");
    assert_eq!(other["requests"], 1);
}

#[test]
fn list_query_supports_stream_event_filters_and_stable_summary() {
    let (_dir, db, stats) = temp_stats_with_db();
    let now = crate::server::logging::now_ms();

    // 1) 显式流式 + 成功 + 敏感词（2 条规则）+ 隐私脱敏（1 条）
    let mut stream_ok = entry("stream-ok", now);
    stream_ok.is_stream = Some(true);
    stream_ok.duration_ms = 2_400;
    stream_ok.first_response_ms = Some(600);
    stream_ok.sensitive_hits = vec![
        SensitiveHit { word: "secret-a".into(), count: 2 },
        SensitiveHit { word: "secret-b".into(), count: 1 },
    ];
    stream_ok.privacy_hits = vec![PrivacyHit {
        kind: "email".into(),
        count: 1,
        action: "mask".into(),
        restored: 1,
    }];
    stats.record(stream_ok);

    // 2) 本机直连：is_stream=None 但首字 < 总耗时，应自动计入流式；同轮退避重试应命中 event=retry
    let mut direct_stream = entry("direct-stream", now + 1);
    direct_stream.origin = "local_direct".into();
    direct_stream.is_stream = None;
    direct_stream.duration_ms = 8_000;
    direct_stream.first_response_ms = Some(2_000);
    direct_stream.attempt_details = vec![AttemptDetail {
        provider: "antigravity".into(),
        account: "a@example.com".into(),
        account_id: String::new(),
        candidate_id: String::new(),
        member_id: String::new(),
        model: "gemini".into(),
        reasoning: String::new(),
        reason: String::new(),
        sticky_hit: false,
        started_at: None,
        response_at: None,
        finished_at: None,
        status: Some(200),
        error: None,
        retries: vec![RetryEvent {
            reason: "rate limit".into(),
            status: Some(429),
            delay_ms: 500,
            error: Some("Too Many Requests: quota burst".into()),
        }],
        notice: None,
        body_bytes: None,
        error_policy: None,
        parallel_batch: None,
        parallel_outcome: None,
        proxy_mode: None,
        proxy_label: None,
        proxy_addr: None,
    }];
    stats.record(direct_stream);

    // 3) 明确非流式 + 失败 + 隐私拦截 + 多轮尝试（失败行费用不应计入 costUsd 汇总）
    let mut non_stream_fail = entry("sync-fail", now + 2);
    non_stream_fail.status = 400;
    non_stream_fail.error = Some("请求被隐私策略拦截".into());
    non_stream_fail.is_stream = Some(false);
    non_stream_fail.attempts = 2;
    non_stream_fail.privacy_hits = vec![PrivacyHit {
        kind: "api_key".into(),
        count: 1,
        action: "block".into(),
        restored: 0,
    }];
    stats.record(non_stream_fail);

    db.with(|conn| {
        conn.execute("UPDATE requests SET cost_usd = 0.12 WHERE id = 'stream-ok'", [])?;
        conn.execute("UPDATE requests SET cost_usd = 0.08 WHERE id = 'direct-stream'", [])?;
        conn.execute("UPDATE requests SET cost_usd = 9.99 WHERE id = 'sync-fail'", [])
    })
    .expect("应能写入测试费用")
    .expect("数据库操作应成功");

    // 4) 未知传输模式（is_stream=None 且无有效首字）+ 进行中
    stats.record_started(
        "running-unknown",
        now + 3,
        "public-model",
        "public-model",
        "",
        "chat_completions",
        &source("zcode", "key:a"),
        false,
    );

    // view=list 全量汇总
    let base_page = stats.query_requests(&RequestQuery {
        list_only: true,
        ..Default::default()
    });
    let summary = &base_page["summary"];
    assert_eq!(summary["total"], 4);
    assert_eq!(summary["completed"], 3);
    assert_eq!(summary["ok"], 2);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["running"], 1);
    assert_eq!(summary["stream"], 2);
    assert_eq!(summary["nonStream"], 1);
    assert_eq!(summary["retried"], 2);
    assert_eq!(summary["sensitive"], 1);
    assert_eq!(summary["privacy"], 2);
    let cost = summary["costUsd"].as_f64().expect("应汇总成功请求的费用");
    assert!((cost - 0.20).abs() < 1e-6, "costUsd 应为 0.20，实际 {cost}");

    // 列表行轻量计数契约
    let stream_row = base_page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "stream-ok")
        .unwrap();
    assert_eq!(stream_row["sensitiveHitCount"], 2);
    assert_eq!(stream_row["privacyHitCount"], 1);

    // 按流式 / 非流式筛选
    assert_eq!(
        ids(&stats, RequestQuery { stream: Some("stream".into()), list_only: true, ..Default::default() }),
        ["direct-stream", "stream-ok"]
    );
    assert_eq!(
        ids(&stats, RequestQuery { stream: Some("non_stream".into()), list_only: true, ..Default::default() }),
        ["sync-fail"]
    );

    // 按网关处理事件筛选，并验证 summary 在快筛联动下保持基础基准稳定
    assert_eq!(
        ids(&stats, RequestQuery { event: Some("retry".into()), list_only: true, ..Default::default() }),
        ["sync-fail", "direct-stream"]
    );
    assert_eq!(
        ids(&stats, RequestQuery { event: Some("sensitive".into()), list_only: true, ..Default::default() }),
        ["stream-ok"]
    );
    let privacy_filtered = stats.query_requests(&RequestQuery {
        event: Some("privacy".into()),
        list_only: true,
        ..Default::default()
    });
    assert_eq!(privacy_filtered["matched"], 2);
    assert_eq!(privacy_filtered["summary"]["total"], 4);
    assert_eq!(privacy_filtered["summary"]["stream"], 2);
}

#[test]
fn facets_and_none_summary_modes_and_model_union_page_match_full() {
    use super::SummaryMode;

    let (_dir, _db, stats) = temp_stats_with_db();
    let now = crate::server::logging::now_ms();

    let mut r1 = entry("m-1", now - 3000);
    r1.model = "alias-a".into();
    r1.upstream_model = "real-b".into();
    r1.is_stream = Some(false);
    stats.record(r1);

    let mut r2 = entry("m-2", now - 2000);
    r2.model = "real-b".into();
    r2.upstream_model = "real-b".into();
    r2.status = 502;
    r2.error = Some("bad gateway".into());
    r2.is_stream = Some(true);
    r2.attempts = 2;
    stats.record(r2);

    let mut r3 = entry("m-3", now - 1000);
    r3.model = "other".into();
    r3.upstream_model = "real-b".into();
    r3.is_stream = Some(true);
    stats.record(r3);

    // Facets 与 Full 在列表顶栏需要的计数维度上保持一致，None 则跳过 summary 与 total
    let full = stats.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Full,
        ..Default::default()
    });
    let facets = stats.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Facets,
        ..Default::default()
    });
    assert_eq!(facets["total"], full["total"]);
    assert_eq!(facets["matched"], full["matched"]);
    assert_eq!(facets["running"], full["running"]);
    assert_eq!(facets["summary"]["failed"], full["summary"]["failed"]);
    assert_eq!(facets["summary"]["nonStream"], full["summary"]["nonStream"]);
    assert_eq!(facets["summary"]["retried"], full["summary"]["retried"]);

    let none = stats.query_requests(&RequestQuery {
        status: Some("error".into()),
        limit: Some(1),
        list_only: true,
        summary_mode: SummaryMode::None,
        ..Default::default()
    });
    assert_eq!(none["matched"], 1);
    assert!(none.get("summary").is_none());

    // model top-K UNION 对 model 与 upstream_model 去重并按 ts DESC 精确分页
    let model_page = stats.query_requests(&RequestQuery {
        model: Some("real-b".into()),
        list_only: true,
        summary_mode: SummaryMode::Facets,
        ..Default::default()
    });
    let ids: Vec<_> = model_page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert_eq!(ids, ["m-3", "m-2", "m-1"]);
}

#[test]
fn request_log_disabled_skips_detail_rows_but_keeps_daily_limiter_and_key_usage() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use super::{LimiterEvent, RunningProgress};

    crate::server::logging::process_started_at();
    let dir = tempfile::tempdir().expect("应当能创建临时目录");
    let db = Db::open(&dir.path().join("agent2api.db")).expect("应当能创建临时数据库");
    let enabled = Arc::new(AtomicBool::new(true));
    let flag = enabled.clone();
    let stats = RequestStats::with_db(Some(db.clone()), move || Retention {
        request_log_enabled: flag.load(Ordering::Relaxed),
        ..Retention::default()
    });
    let now = crate::server::logging::now_ms();

    // 1. 开启期间开始的在途请求，切关后收尾仍应正常转终态，不留僵尸在途行。
    stats.record_started(
        "inflight",
        now,
        "public-model",
        "public-model",
        "",
        "chat_completions",
        &source("zcode", "key:a"),
        false,
    );
    enabled.store(false, Ordering::Relaxed);
    stats.record(entry("inflight", now));

    // 2. 关闭后新请求不再写入 requests / request_raw，但按天报表、限流和 Key 用量仍保留。
    stats.record_started(
        "off-run",
        now + 1,
        "public-model",
        "public-model",
        "",
        "chat_completions",
        &source("zcode", "key:a"),
        false,
    );
    let progress = RunningProgress {
        provider: "test-provider".into(),
        account_id: "acc-1".into(),
        account_name: "acc-1".into(),
        upstream_model: "wire-model".into(),
        upstream_reasoning: String::new(),
        upstream_protocol: "chat_completions".into(),
        downstream_request_id: String::new(),
        upstream_request_id: String::new(),
        attempts: 1,
        first_response_ms: Some(12),
        phase: "streaming".into(),
        phase_started_at: Some(now + 1),
        attempt_details: Vec::new(),
        route: None,
        sensitive_hits: Vec::new(),
        privacy_hits: Vec::new(),
    };
    assert!(stats.update_running("off-run", &progress));
    stats.finalize_interrupted("off-run", "客户端断开", &progress, now + 2);

    let done = entry("off-done", now + 3);
    stats.record_with_limiter(
        done,
        Some(LimiterEvent {
            account: "acc-1",
            request: "off-done",
            model: "wire-model",
            channel: "default",
            tokens: 10,
            started_at: now + 3,
            finished_at: now + 4,
        }),
    );
    stats.store_raw("off-done", now + 3, Some("req-body"), Some("resp-body"));

    let page = stats.query_requests(&RequestQuery::default());
    assert_eq!(page["requestLogEnabled"], false);
    assert_eq!(page["total"], 1);
    assert_eq!(page["running"], 0);
    assert_eq!(ids(&stats, RequestQuery::default()), ["inflight"]);
    assert!(stats.raw_body("off-done").is_none());

    let summary = stats.usage_summary("today", None, None, None, None);
    assert_eq!(summary["overview"]["requests"], 2);
    assert_eq!(summary["overview"]["tokens"], 20);

    let (limiter_count, key_usage_count): (i64, i64) = db
        .with(|conn| {
            let limiter: i64 = conn.query_row(
                "SELECT COUNT(*) FROM account_limiter_events WHERE id = 'off-done'",
                [],
                |row| row.get(0),
            )?;
            let key_usage: i64 = conn.query_row(
                "SELECT COUNT(*) FROM api_key_usage_events WHERE id = 'off-done'",
                [],
                |row| row.get(0),
            )?;
            Ok::<_, rusqlite::Error>((limiter, key_usage))
        })
        .expect("数据库可用")
        .expect("应当能查询限流与 Key 用量事件");
    assert_eq!(limiter_count, 1);
    assert_eq!(key_usage_count, 1);
}

#[test]
fn interrupted_running_request_preserves_and_clamps_request_ids() {
    use super::RunningProgress;

    let (_dir, stats) = temp_stats();
    let now = super::now_ms();
    stats.record_started(
        "req-408",
        now,
        "gpt-5",
        "gpt-5",
        "",
        "chat_completions",
        &source("cursor", "key:a"),
        false,
    );
    let oversized_down = format!("x-request-id: {}", "d".repeat(400));
    let progress = RunningProgress {
        provider: "workbuddy".into(),
        account_id: "acc-1".into(),
        account_name: "acc-1".into(),
        upstream_model: "gpt-5".into(),
        upstream_reasoning: String::new(),
        upstream_protocol: "chat_completions".into(),
        downstream_request_id: oversized_down,
        upstream_request_id: "x-request-id: up-408\r\n".into(),
        attempts: 1,
        first_response_ms: None,
        phase: "waiting".into(),
        phase_started_at: Some(now),
        attempt_details: Vec::new(),
        route: None,
        sensitive_hits: Vec::new(),
        privacy_hits: Vec::new(),
    };
    stats.finalize_interrupted("req-408", "客户端断开", &progress, now + 50);

    let page = stats.query_requests(&RequestQuery::default());
    let row = &page["entries"][0];
    assert_eq!(row["status"], 408);
    assert_eq!(row["upstreamRequestId"], "x-request-id: up-408");
    let stored_down = row["downstreamRequestId"].as_str().unwrap_or("");
    assert_eq!(
        stored_down.chars().count(),
        crate::server::core::upstream::usage::MAX_REQUEST_ID_CHARS
    );
    assert!(stored_down.starts_with("x-request-id: "));
}

#[test]
fn usage_summary_populates_heatmap_cost_range_buckets_and_multiyear_aggregates() {
    let (_dir, db, stats) = temp_stats_with_db();
    let now = crate::server::logging::now_ms();
    let today_date = super::clock::day_of(now);
    let today_key = super::clock::date_key(today_date);

    let mut r1 = entry("hm-1", now);
    r1.total_tokens = 1200;
    stats.record(r1);

    let mut r2 = entry("hm-2", now + 100);
    r2.total_tokens = 800;
    stats.record(r2);

    // 写入费用与一条跨年的历史日报行（验证按周/按月可突破近 1 年限制）
    db.with_mut(|conn| {
        conn.execute("UPDATE requests SET cost_usd = 0.25 WHERE id = 'hm-1'", [])?;
        conn.execute("UPDATE requests SET cost_usd = 0.15 WHERE id = 'hm-2'", [])?;
        conn.execute(
            "UPDATE request_daily SET cost_usd = 0.40 WHERE date = ?1",
            rusqlite::params![today_key],
        )?;
        conn.execute(
            "INSERT INTO request_daily (date, requests, successful, tokens, cost_usd)
             VALUES ('2024-03-15', 5, 5, 5000, 1.25)",
            [],
        )
    })
    .expect("数据库可用")
    .expect("应能写入测试费用与历史日报");

    // today 档：返回 371 槽精细分桶 heatmapRange，且 heatmap 当日项含 costUsd
    let today_summary = stats.usage_summary("today", None, None, None, None);
    let hm_range = &today_summary["heatmapRange"];
    assert_eq!(hm_range["slots"], 371);
    let buckets = hm_range["buckets"].as_array().expect("应返回稀疏分桶列表");
    assert!(!buckets.is_empty());
    let bucket_reqs: i64 = buckets.iter().map(|b| b["requests"].as_i64().unwrap_or(0)).sum();
    let bucket_tokens: i64 = buckets.iter().map(|b| b["tokens"].as_i64().unwrap_or(0)).sum();
    let bucket_cost: f64 = buckets.iter().map(|b| b["costUsd"].as_f64().unwrap_or(0.0)).sum();
    assert_eq!(bucket_reqs, 2);
    assert_eq!(bucket_tokens, 2000);
    assert!((bucket_cost - 0.40).abs() < 1e-6);

    let today_hm_day = today_summary["heatmap"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["date"] == today_key)
        .expect("近一年按天热力图应包含今天");
    assert!((today_hm_day["costUsd"].as_f64().unwrap_or(0.0) - 0.40).abs() < 1e-6);

    // 跨年周/月聚合包含 2024 年历史行与当年行
    let weeks = today_summary["heatmapWeeks"].as_array().expect("应返回 heatmapWeeks");
    let months = today_summary["heatmapMonths"].as_array().expect("应返回 heatmapMonths");
    let past_week = weeks
        .iter()
        .find(|w| w["year"] == 2024)
        .expect("heatmapWeeks 应包含 2024 历史行");
    assert_eq!(past_week["requests"], 5);
    assert_eq!(past_week["tokens"], 5000);
    assert!((past_week["costUsd"].as_f64().unwrap_or(0.0) - 1.25).abs() < 1e-6);

    let past_month = months
        .iter()
        .find(|m| m["year"] == 2024 && m["month"] == 3)
        .expect("heatmapMonths 应包含 2024 年 3 月");
    assert_eq!(past_month["requests"], 5);
    assert_eq!(past_month["tokens"], 5000);
    assert!((past_month["costUsd"].as_f64().unwrap_or(0.0) - 1.25).abs() < 1e-6);

    // all 档（跨度 >= 365 天）不再查明细分桶，但保留跨年周/月聚合
    let all_summary = stats.usage_summary("all", None, None, None, None);
    assert!(all_summary.get("heatmapRange").is_none());
    assert!(all_summary["heatmapMonths"].as_array().unwrap().len() >= 2);
}

#[test]
fn local_direct_requests_expose_and_rename_device_name() {
    use super::record::ORIGIN_LOCAL_DIRECT;
    use super::{LocalDirectIngestItem, LocalDirectRef};

    let (_dir, stats) = temp_stats();
    let now = chrono::Utc::now().timestamp_millis();

    let make_item = |req_id: &str, source_key: &str, device_id: &str, device_name: &str, offset_ms: i64| {
        let mut entry = NewRequestEntry::new("claude-sonnet-4", 200);
        entry.id = req_id.to_string();
        entry.ts = Some(now + offset_ms);
        entry.provider = Some("antigravity".to_string());
        entry.account_id = "local-direct:antigravity:desktop".to_string();
        entry.account_name = "桌面版".to_string();
        entry.origin = ORIGIN_LOCAL_DIRECT.to_string();
        entry.source = source("antigravity", "local_direct");
        entry.prompt_tokens = 100;
        entry.completion_tokens = 50;
        entry.total_tokens = 150;
        LocalDirectIngestItem {
            entry,
            reference: LocalDirectRef {
                request_id: req_id.to_string(),
                agent_id: "antigravity".to_string(),
                root_kind: "desktop".to_string(),
                source_key: source_key.to_string(),
                conversation_id: format!("conv-{req_id}"),
                conversation_title: "测试会话".to_string(),
                workspace_uri: String::new(),
                db_path: String::new(),
                transcript_path: String::new(),
                step_index: 1,
                response_id: String::new(),
                ts: now + offset_ms,
                created_at: now + offset_ms,
                device_id: device_id.to_string(),
                device_name: device_name.to_string(),
            },
        }
    };

    let report = stats
        .ingest_local_direct(
            vec![
                make_item("ld-home-1", "src-home-1", "pc-home-111", "HOMEPC", 10),
                make_item("ld-work-1", "src-work-1", "pc-work-222", "WORKPC", 20),
                make_item("ld-srv-1", "src-srv-1", "", "", 30),
            ],
            &[],
        )
        .expect("应成功写入本机直连测试记录");
    assert_eq!(report.inserted, 3);

    let list_page = stats.query_requests(&RequestQuery {
        list_only: true,
        limit: Some(10),
        ..Default::default()
    });
    let rows = list_page["entries"].as_array().expect("entries 应为数组");
    let by_id = |id: &str| rows.iter().find(|r| r["id"] == id).expect("应能找到对应行");
    assert_eq!(by_id("ld-home-1")["deviceId"], "pc-home-111");
    assert_eq!(by_id("ld-home-1")["deviceName"], "HOMEPC");
    assert_eq!(by_id("ld-work-1")["deviceId"], "pc-work-222");
    assert_eq!(by_id("ld-work-1")["deviceName"], "WORKPC");
    assert!(by_id("ld-srv-1").get("deviceId").is_none());
    assert!(by_id("ld-srv-1").get("deviceName").is_none());

    let updated = stats
        .rename_local_direct_device("pc-home-111", "家里电脑")
        .expect("改名应成功");
    assert_eq!(updated, 1);

    let after_page = stats.query_requests(&RequestQuery {
        list_only: true,
        limit: Some(10),
        ..Default::default()
    });
    let after_rows = after_page["entries"].as_array().expect("entries 应为数组");
    let home_row = after_rows.iter().find(|r| r["id"] == "ld-home-1").unwrap();
    let work_row = after_rows.iter().find(|r| r["id"] == "ld-work-1").unwrap();
    assert_eq!(home_row["deviceName"], "家里电脑");
    assert_eq!(work_row["deviceName"], "WORKPC");

    let detail = stats
        .request_detail(None, Some("ld-home-1"), None)
        .expect("应能查到详情");
    assert_eq!(detail["deviceId"], "pc-home-111");
    assert_eq!(detail["deviceName"], "家里电脑");
    assert_eq!(detail["localDirect"]["deviceId"], "pc-home-111");
    assert_eq!(detail["localDirect"]["deviceName"], "家里电脑");
}

#[test]
fn client_models_and_client_ips_come_from_daily_and_survive_request_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("agent2api.db")).unwrap();
    let stats = RequestStats::with_db(Some(db.clone()), Retention::default);
    let now = crate::server::logging::now_ms();

    let mut req1 = entry("ip-1", now);
    req1.upstream_model = "claude-opus-4-6".into();
    req1.source = RequestSource {
        client: "ZCode".into(),
        client_ip: "10.0.0.8".into(),
        api_key: ApiKeyIdentity::from_filter("key:a").unwrap(),
        ..Default::default()
    };
    req1.prompt_tokens = 80;
    req1.completion_tokens = 20;
    req1.total_tokens = 100;
    stats.record(req1);

    let mut req2 = entry("ip-2", now + 10);
    req2.upstream_model = "gemini-4-neon".into();
    req2.source = RequestSource {
        client: "ZCode".into(),
        client_ip: "10.0.0.9".into(),
        api_key: ApiKeyIdentity::from_filter("key:a").unwrap(),
        ..Default::default()
    };
    req2.prompt_tokens = 40;
    req2.completion_tokens = 10;
    req2.total_tokens = 50;
    stats.record(req2);

    // 清空 requests 明细表后，按天汇总仍能直接给出客户端模型分布与客户端 IP 统计（零扫明细表）
    db.with_mut(|conn| conn.execute("DELETE FROM requests", [])).unwrap().unwrap();

    let summary = stats.usage_summary("all", None, None, None, None);
    let ips = summary["clientIps"].as_array().expect("clientIps 应为数组");
    assert_eq!(ips.len(), 2);
    assert_eq!(ips[0]["id"], "10.0.0.8");
    assert_eq!(ips[0]["totalTokens"], 100);
    assert_eq!(ips[1]["id"], "10.0.0.9");
    assert_eq!(ips[1]["totalTokens"], 50);

    // 轻量来源明细视图仅返回详情字段，不携带 dailyTrend / heatmap / overview 等重负载
    let light = stats.usage_source_detail("all", None, None, Some("ZCode"), None);
    assert!(light.get("dailyTrend").is_none());
    assert!(light.get("heatmap").is_none());
    assert!(light.get("overview").is_none());
    assert_eq!(light["clientDetail"]["id"], "ZCode");
    assert_eq!(light["clientDetail"]["requests"], 2);
    assert_eq!(light["clientDetail"]["modelsComplete"], true);
    let models = light["clientDetail"]["models"].as_array().expect("models 应为数组");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["model"], "claude-opus-4-6");
    assert_eq!(models[0]["totalTokens"], 100);
    assert_eq!(models[1]["model"], "gemini-4-neon");
    assert_eq!(models[1]["totalTokens"], 50);
}

#[test]
fn backfill_source_dimensions_v3_recovers_client_models_and_client_ips() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("agent2api.db")).unwrap();
    let stats = RequestStats::with_db(Some(db.clone()), Retention::default);
    let now = crate::server::logging::now_ms();
    let today = super::clock::date_key(super::clock::day_of(now));

    let mut req = entry("legacy-v2-1", now);
    req.upstream_model = "gpt-5.4".into();
    req.source = RequestSource {
        client: "Codex".into(),
        client_ip: "192.168.1.23".into(),
        api_key: ApiKeyIdentity::from_filter("env").unwrap(),
        ..Default::default()
    };
    req.prompt_tokens = 60;
    req.completion_tokens = 40;
    req.total_tokens = 100;
    stats.record(req);

    // 模拟升级前 v2 日报：client_stats 缺少 models，client_ip_stats 为空，source_stats_version = 2
    let legacy_clients = json!([{
        "client": "Codex",
        "label": "",
        "requests": 1,
        "successful": 1,
        "tokens": 100,
        "promptTokens": 60,
        "completionTokens": 40,
        "cacheReadTokens": 0,
        "tokenDetailsRequests": 1
    }])
    .to_string();
    db.with_mut(|conn| {
        conn.execute(
            "UPDATE request_daily SET client_stats = ?1, client_ip_stats = '[]', source_stats_version = 2 WHERE date = ?2",
            rusqlite::params![legacy_clients, today],
        )
    })
    .unwrap()
    .unwrap();

    stats.backfill_source_dimensions();

    let version: i64 = db
        .with(|conn| {
            conn.query_row(
                "SELECT source_stats_version FROM request_daily WHERE date = ?1",
                [&today],
                |row| row.get(0),
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(version, super::source::SOURCE_STATS_VERSION);

    let light = stats.usage_source_detail("today", None, None, Some("Codex"), None);
    assert_eq!(light["clientDetail"]["modelsComplete"], true);
    assert_eq!(light["clientDetail"]["models"][0]["model"], "gpt-5.4");
    assert_eq!(light["clientDetail"]["models"][0]["totalTokens"], 100);

    let summary = stats.usage_summary("today", None, None, None, None);
    assert_eq!(summary["clientIps"][0]["id"], "192.168.1.23");
    assert_eq!(summary["clientIps"][0]["totalTokens"], 100);
}

#[test]
fn local_direct_rescan_repairs_placeholder_model_and_daily_stats() {
    use super::record::ORIGIN_LOCAL_DIRECT;
    use super::{LocalDirectIngestItem, LocalDirectRef};

    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();

    let make_item = |req_id: &str,
                     source_key: &str,
                     model: &str,
                     reasoning: &str,
                     offset_ms: i64| {
        let mut entry = NewRequestEntry::new(model, 200);
        entry.id = req_id.to_string();
        entry.ts = Some(now + offset_ms);
        entry.provider = Some("antigravity".to_string());
        entry.client_model = model.to_string();
        entry.upstream_model = model.to_string();
        entry.client_reasoning = reasoning.to_string();
        entry.upstream_reasoning = reasoning.to_string();
        entry.client_protocol = "gemini".to_string();
        entry.upstream_protocol = "gemini".to_string();
        entry.account_id = "local-direct:antigravity:desktop".to_string();
        entry.account_name = "桌面版".to_string();
        entry.origin = ORIGIN_LOCAL_DIRECT.to_string();
        entry.source = source("Antigravity", "local_direct");
        entry.prompt_tokens = 400_000;
        entry.completion_tokens = 2_000;
        entry.total_tokens = 402_000;
        entry.cache_read_tokens = 390_000;
        LocalDirectIngestItem {
            entry,
            reference: LocalDirectRef {
                request_id: req_id.to_string(),
                agent_id: "antigravity".to_string(),
                root_kind: "desktop".to_string(),
                source_key: source_key.to_string(),
                conversation_id: "conv-big".to_string(),
                conversation_title: "长对话".to_string(),
                workspace_uri: String::new(),
                db_path: String::new(),
                transcript_path: String::new(),
                step_index: 442,
                response_id: String::new(),
                ts: now + offset_ms,
                created_at: now + offset_ms,
                device_id: "pc-home".to_string(),
                device_name: "HOMEPC".to_string(),
            },
        }
    };

    // 1. 首次入库：第一条落成占位模型 antigravity，第二条已有真实模型
    let first = stats
        .ingest_local_direct(
            vec![
                make_item("ld-ag-bad", "antigravity:desktop:conv-big:r:1", "antigravity", "", 10),
                make_item("ld-ag-ok", "antigravity:desktop:conv-big:r:2", "claude-sonnet-4", "high", 20),
            ],
            &[],
        )
        .expect("首次导入应成功");
    assert_eq!(first.inserted, 2);

    // 预热来源日报缓存，确认修复后会自动失效刷新
    let before_origin = stats.usage_summary("today", None, None, None, Some("local_direct"));
    let before_models: Vec<&str> = before_origin["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["model"].as_str())
        .collect();
    assert!(before_models.contains(&"antigravity"));

    // 2. 重扫：第一条携带真实模型 gemini-4-neon + xhigh；第二条即便传了别的模型也不应覆盖
    let second = stats
        .ingest_local_direct(
            vec![
                make_item("ld-ag-bad", "antigravity:desktop:conv-big:r:1", "gemini-4-neon", "xhigh", 10),
                make_item("ld-ag-ok", "antigravity:desktop:conv-big:r:2", "gemini-2.5-pro", "low", 20),
            ],
            &[],
        )
        .expect("重扫导入应成功");
    assert_eq!(second.inserted, 0);
    assert_eq!(second.deduped_existing, 2);

    let list_page = stats.query_requests(&RequestQuery {
        list_only: true,
        limit: Some(10),
        ..Default::default()
    });
    let rows = list_page["entries"].as_array().expect("entries 应为数组");
    let repaired = rows.iter().find(|r| r["id"] == "ld-ag-bad").unwrap();
    assert_eq!(repaired["model"], "gemini-4-neon");
    assert_eq!(repaired["upstreamModel"], "gemini-4-neon");
    assert_eq!(repaired["clientReasoning"], "xhigh");
    assert_eq!(repaired["upstreamReasoning"], "xhigh");

    let untouched = rows.iter().find(|r| r["id"] == "ld-ag-ok").unwrap();
    assert_eq!(untouched["model"], "claude-sonnet-4");
    assert_eq!(untouched["clientReasoning"], "high");

    // 3. 总日报与按来源日报均不再残留占位模型 antigravity
    for origin_filter in [None, Some("local_direct")] {
        let summary = stats.usage_summary("today", None, None, None, origin_filter);
        let models: Vec<&str> = summary["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["model"].as_str())
            .collect();
        assert!(models.contains(&"gemini-4-neon"), "origin={origin_filter:?} models={models:?}");
        assert!(models.contains(&"claude-sonnet-4"), "origin={origin_filter:?} models={models:?}");
        assert!(!models.contains(&"antigravity"), "origin={origin_filter:?} models={models:?}");
    }
}

#[test]
fn filter_options_skip_scan_matches_active_rows_and_excludes_cleared() {
    let (_dir, stats, now) = seed();
    // 额外写入一条高频 provider/client 及一条仅测试请求，再追加一条随后被 log_cleared 隐藏的记录
    let mut extra = entry("ok-2", now + 10);
    extra.provider = Some("other-provider".into());
    extra.source = RequestSource {
        client: "zcode".into(),
        api_key: ApiKeyIdentity {
            id: "a".into(),
            name: "主力密钥".into(),
            source: "key".into(),
        },
        ..Default::default()
    };
    stats.record(extra);
    let mut extra3 = entry("ok-3", now + 20);
    extra3.provider = Some("other-provider".into());
    extra3.source = source("zcode", "env");
    stats.record(extra3);

    let mut test_only = entry("test-only", now + 30);
    test_only.is_test = true;
    test_only.provider = Some("probe-only".into());
    test_only.model = "probe-model".into();
    test_only.upstream_model = "probe-upstream".into();
    test_only.source = source("zcode", "env");
    stats.record(test_only);

    let mut cleared = entry("cleared-row", now + 40);
    cleared.provider = Some("cleared-provider".into());
    cleared.model = "cleared-model".into();
    cleared.upstream_model = "cleared-upstream".into();
    cleared.source = source("cleared-client", "key:cleared");
    stats.record(cleared);
    stats.db.as_ref().unwrap().with(|conn| {
        conn.execute("UPDATE requests SET log_cleared = 1 WHERE id = 'cleared-row'", [])
    });
    stats.filters_cache.invalidate();

    let opts = stats.filter_options();
    let models: Vec<&str> = opts["models"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(models.contains(&"public-model"));
    assert!(models.contains(&"wire-model"));
    assert!(models.contains(&"probe-model"));
    assert!(models.contains(&"probe-upstream"));
    assert!(!models.contains(&"cleared-model"));
    assert!(!models.contains(&"cleared-upstream"));

    let providers: Vec<&str> = opts["providers"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    // other-provider 在 request_daily 中累计 3 次，应排在 test-provider 之前，且不含 cleared-provider
    assert_eq!(providers.first().copied(), Some("other-provider"));
    assert!(providers.contains(&"test-provider"));
    assert!(providers.contains(&"probe-only"));
    assert!(!providers.contains(&"cleared-provider"));

    let clients: Vec<&str> = opts["clients"].as_array().unwrap().iter().filter_map(|v| v["value"].as_str()).collect();
    assert!(clients.contains(&"zcode"));
    assert!(clients.contains(&"codex"));
    assert!(clients.contains(&""));
    assert!(!clients.contains(&"cleared-client"));

    let keys = opts["apiKeys"].as_array().unwrap();
    let key_vals: Vec<&str> = keys.iter().filter_map(|v| v["value"].as_str()).collect();
    assert!(key_vals.contains(&"key:a"));
    assert!(key_vals.contains(&"env"));
    assert!(key_vals.contains(&"unknown"));
    assert!(!key_vals.contains(&"key:cleared"));
    let key_a = keys.iter().find(|v| v["value"] == "key:a").unwrap();
    assert_eq!(key_a["label"], "主力密钥");
}

#[test]
fn usage_summary_embeds_default_top_client_detail_and_bounded_source_detail_filters_days() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();
    let old = now - 20 * 24 * 60 * 60 * 1000;

    let mut top = entry("top-now", now);
    top.source = source("Antigravity", "key:a");
    top.total_tokens = 500;
    stats.record(top);

    let mut second = entry("sec-now", now + 1);
    second.source = source("Codex", "env");
    second.total_tokens = 100;
    stats.record(second);

    let mut ancient = entry("old-row", old);
    ancient.source = source("Antigravity", "key:a");
    ancient.total_tokens = 9_000;
    stats.record(ancient);

    let summary = stats.usage_summary("7", None, None, None, None);
    assert_eq!(summary["clientDetail"]["id"], "Antigravity");
    assert_eq!(summary["clientDetail"]["totalTokens"], 500);
    assert_eq!(summary["clientDetail"]["requests"], 1);
    assert_eq!(summary["clientDetail"]["models"][0]["model"], "wire-model");

    let detail_7d = stats.usage_source_detail("7", None, None, Some("Antigravity"), None);
    assert_eq!(detail_7d["clientDetail"]["totalTokens"], 500);

    let detail_all = stats.usage_source_detail("all", None, None, Some("Antigravity"), None);
    assert_eq!(detail_all["clientDetail"]["totalTokens"], 9_500);

    // 显式只查 apiKey 时不误塞默认 clientDetail
    let by_key = stats.usage_summary("7", None, Some("env"), None, None);
    assert!(by_key["clientDetail"].is_null());
    assert_eq!(by_key["apiKeyDetail"]["filterValue"], "env");
}

#[test]
fn successful_request_preserves_service_tier_in_list_and_detail() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();

    let mut ok = entry("tier-200", now);
    ok.status = 200;
    ok.route = serde_json::json!({
        "strategy": "order",
        "picked": "a1",
        "ordered": [{"id": "a1"}, {"id": "a2"}, {"id": "a3"}, {"id": "a4"}],
        "serviceTier": {
            "requested": "priority",
            "outbound": "priority",
            "response": "priority",
            "adaptation": "passthrough"
        },
        "configSnapshot": {
            "groupId": "grp-1",
            "members": [{"id": "m1"}, {"id": "m2"}]
        }
    });
    stats.record(ok);

    let mut failed = entry("tier-400", now + 1);
    failed.status = 400;
    failed.error = Some("bad request".into());
    failed.route = serde_json::json!({
        "strategy": "order",
        "picked": "a1",
        "ordered": [{"id": "a1"}, {"id": "a2"}, {"id": "a3"}, {"id": "a4"}],
        "serviceTier": {
            "requested": "priority",
            "outbound": "priority"
        }
    });
    stats.record(failed);

    let page = stats.query_requests(&RequestQuery::default());
    let items = page["entries"].as_array().expect("items array");
    let ok_row = items.iter().find(|item| item["id"] == "tier-200").expect("200 row");
    assert_eq!(ok_row["requestedServiceTier"], "priority");
    assert_eq!(ok_row["outboundServiceTier"], "priority");
    assert_eq!(ok_row["responseServiceTier"], "priority");
    assert_eq!(ok_row["serviceTierAdaptation"], "passthrough");
    assert_eq!(ok_row["effectiveServiceTier"], "priority");

    let failed_row = items.iter().find(|item| item["id"] == "tier-400").expect("400 row");
    assert_eq!(failed_row["requestedServiceTier"], "priority");
    assert_eq!(failed_row["outboundServiceTier"], "priority");
    assert_eq!(failed_row["effectiveServiceTier"], "priority");

    let ok_detail = stats
        .request_detail(None, Some("tier-200"), None)
        .expect("200 detail");
    assert_eq!(ok_detail["requestedServiceTier"], "priority");
    assert_eq!(ok_detail["outboundServiceTier"], "priority");
    assert_eq!(ok_detail["responseServiceTier"], "priority");
    assert_eq!(ok_detail["serviceTierAdaptation"], "passthrough");
    assert_eq!(ok_detail["effectiveServiceTier"], "priority");
    assert_eq!(ok_detail["route"]["compact"], true);
    assert_eq!(ok_detail["route"]["ordered"].as_array().unwrap().len(), 3);
    assert!(ok_detail["route"]["configSnapshot"].get("members").is_none());
    assert_eq!(ok_detail["route"]["serviceTier"]["outbound"], "priority");

    let failed_detail = stats
        .request_detail(None, Some("tier-400"), None)
        .expect("400 detail");
    assert!(failed_detail["route"].get("compact").is_none());
    assert_eq!(failed_detail["route"]["ordered"].as_array().unwrap().len(), 4);
    assert_eq!(failed_detail["route"]["serviceTier"]["outbound"], "priority");
}

#[test]
fn reprice_narrow_columns_preserve_service_tier_and_vision_compatibility_combinations() {
    let (_dir, stats) = temp_stats();
    let now = crate::server::logging::now_ms();

    let mut both = entry("reprice-both", now);
    both.status = 200;
    both.route = serde_json::json!({
        "serviceTier": { "requested": "priority", "outbound": "priority", "response": "priority" },
        "visionCompatibility": { "mode": "assist_call" }
    });
    stats.record(both);

    let mut tier_only = entry("reprice-tier", now + 1);
    tier_only.status = 200;
    tier_only.route = serde_json::json!({
        "serviceTier": { "requested": "priority", "outbound": "priority" }
    });
    stats.record(tier_only);

    let mut vision_only = entry("reprice-vision", now + 2);
    vision_only.status = 200;
    vision_only.route = serde_json::json!({
        "visionCompatibility": { "mode": "assist_call" }
    });
    stats.record(vision_only);

    let mut neither = entry("reprice-none", now + 3);
    neither.status = 200;
    neither.route = serde_json::json!({ "strategy": "order" });
    stats.record(neither);

    let rows = stats
        .db
        .as_ref()
        .unwrap()
        .with(|conn| super::sql::select_between_with_row_id(conn, now - 1000, now + 1000, false))
        .expect("db handle should be available")
        .expect("narrow reprice query should succeed");
    let find = |id: &str| {
        rows.iter()
            .find(|(_, item)| item.id == id)
            .map(|(_, item)| item.route.clone())
            .expect(id)
    };
    let r_both = find("reprice-both");
    assert_eq!(r_both["serviceTier"]["outbound"], "priority");
    assert_eq!(r_both["visionCompatibility"]["mode"], "assist_call");

    let r_tier = find("reprice-tier");
    assert_eq!(r_tier["serviceTier"]["outbound"], "priority");
    assert!(r_tier.get("visionCompatibility").is_none());

    let r_vision = find("reprice-vision");
    assert_eq!(r_vision["visionCompatibility"]["mode"], "assist_call");
    assert!(r_vision.get("serviceTier").is_none());

    assert!(find("reprice-none").is_null());
}

#[test]
fn queue_notice_only_is_excluded_from_retry_and_process_facts() {
    use super::SummaryMode;

    let make_detail = |retries: Vec<RetryEvent>, notice: Option<&str>| AttemptDetail {
        provider: "test-provider".into(),
        account: "a@example.com".into(),
        account_id: String::new(),
        candidate_id: String::new(),
        member_id: String::new(),
        model: "wire-model".into(),
        reasoning: String::new(),
        reason: String::new(),
        sticky_hit: false,
        started_at: None,
        response_at: None,
        finished_at: None,
        status: Some(200),
        error: None,
        retries,
        notice: notice.map(str::to_string),
        body_bytes: None,
        error_policy: None,
        parallel_batch: None,
        parallel_outcome: None,
        proxy_mode: None,
        proxy_label: None,
        proxy_addr: None,
    };

    let make_queue_only = |id: &str, ts: i64| {
        let mut item = entry(id, ts);
        item.attempts = 1;
        item.attempt_details = vec![make_detail(Vec::new(), Some("本地并发排队（等待 60.0 秒）"))];
        item.route = json!({ "localQueueWaitMs": 60_000 });
        item
    };

    let list_rows = |stats: &RequestStats| {
        let plan = super::sql::FilterPlan::of(&RequestQuery::default());
        stats
            .db
            .as_ref()
            .unwrap()
            .with(|conn| super::sql::select_page_list_desc(conn, &plan, 0, 10))
            .expect("db handle should be available")
            .expect("list query should succeed")
    };

    let now = crate::server::logging::now_ms();

    // 场景 1：仅本地排队 notice（attempts=1、retries=[]）不计入重试，但保留排队耗时
    let (_dir1, stats1) = temp_stats();
    stats1.record(make_queue_only("queue-only", now));

    let rows1 = list_rows(&stats1);
    assert_eq!(rows1.len(), 1);
    assert!(!rows1[0].has_process_facts);
    assert_eq!(rows1[0].local_queue_wait_ms, Some(60_000));

    let full1 = stats1.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Full,
        ..Default::default()
    });
    assert_eq!(full1["summary"]["retried"], 0);
    assert_eq!(full1["entries"][0]["hasProcessFacts"], false);
    assert_eq!(full1["entries"][0]["queueWaitMs"], 60_000);

    let facets1 = stats1.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Facets,
        ..Default::default()
    });
    assert_eq!(facets1["summary"]["retried"], 0);
    assert!(ids(
        &stats1,
        RequestQuery {
            event: Some("retry".into()),
            list_only: true,
            ..Default::default()
        }
    )
    .is_empty());

    // 场景 2：加入真正的换号重试（attempts=2），仅该条命中重试
    let mut switched = entry("retry-attempts", now + 1);
    switched.attempts = 2;
    stats1.record(switched);

    let rows_switched = list_rows(&stats1);
    let switched_row = rows_switched.iter().find(|r| r.id == "retry-attempts").unwrap();
    let queue_row = rows_switched.iter().find(|r| r.id == "queue-only").unwrap();
    assert!(switched_row.has_process_facts);
    assert!(!queue_row.has_process_facts);
    assert_eq!(queue_row.local_queue_wait_ms, Some(60_000));

    let full_switched = stats1.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Full,
        ..Default::default()
    });
    assert_eq!(full_switched["summary"]["retried"], 1);
    let facets_switched = stats1.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Facets,
        ..Default::default()
    });
    assert_eq!(facets_switched["summary"]["retried"], 1);
    assert_eq!(
        ids(
            &stats1,
            RequestQuery {
                event: Some("retry".into()),
                list_only: true,
                ..Default::default()
            }
        ),
        ["retry-attempts"]
    );

    // 场景 3：加入真正的内部退避重试（attempts=1、retries 非空），仅该条命中重试且同时保留排队耗时
    let (_dir2, stats2) = temp_stats();
    stats2.record(make_queue_only("queue-only", now));

    let mut internal = entry("retry-internal", now + 1);
    internal.attempts = 1;
    internal.route = json!({ "localQueueWaitMs": 5_000 });
    internal.attempt_details = vec![make_detail(
        vec![RetryEvent {
            reason: "rate limit".into(),
            status: Some(429),
            delay_ms: 500,
            error: Some("Too Many Requests".into()),
        }],
        Some("本地并发排队（等待 5.0 秒）"),
    )];
    stats2.record(internal);

    let rows_internal = list_rows(&stats2);
    let internal_row = rows_internal.iter().find(|r| r.id == "retry-internal").unwrap();
    let queue_row2 = rows_internal.iter().find(|r| r.id == "queue-only").unwrap();
    assert!(internal_row.has_process_facts);
    assert_eq!(internal_row.local_queue_wait_ms, Some(5_000));
    assert!(!queue_row2.has_process_facts);
    assert_eq!(queue_row2.local_queue_wait_ms, Some(60_000));

    let full_internal = stats2.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Full,
        ..Default::default()
    });
    assert_eq!(full_internal["summary"]["retried"], 1);
    let facets_internal = stats2.query_requests(&RequestQuery {
        list_only: true,
        summary_mode: SummaryMode::Facets,
        ..Default::default()
    });
    assert_eq!(facets_internal["summary"]["retried"], 1);
    assert_eq!(
        ids(
            &stats2,
            RequestQuery {
                event: Some("retry".into()),
                list_only: true,
                ..Default::default()
            }
        ),
        ["retry-internal"]
    );
}
