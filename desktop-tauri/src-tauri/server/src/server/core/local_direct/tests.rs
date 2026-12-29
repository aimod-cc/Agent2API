use std::collections::HashMap;

use serde_json::json;

use super::manifest::{
    is_safe_env_var, is_safe_rel_path, is_valid_slug, looks_like_collector_zip, prepare_zip_bytes,
    AllowedRootSpec,
};
use super::protocol::{record_to_ingest_item, CollectorScanRecord, RECENT_ACCOUNT_WINDOW_MS};
use super::roots::{discover_for_manifest, PathGuard};
use crate::server::db::Db;
use crate::server::request_stats::{
    NewRequestEntry, RequestQuery, RequestSource, RequestStats, Retention,
};

fn temp_stats() -> (tempfile::TempDir, RequestStats) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("agent2api.db")).unwrap();
    let stats = RequestStats::with_db(Some(db), Retention::default);
    (dir, stats)
}

#[test]
fn path_guard_blocks_outside_and_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("allowed");
    let secret = dir.path().join("secret");
    std::fs::create_dir_all(allowed.join("sub")).unwrap();
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(allowed.join("sub").join("ok.jsonl"), "{}\n").unwrap();
    std::fs::write(secret.join("private.txt"), "topsecret").unwrap();

    let guard = PathGuard::from_paths([&allowed]);
    assert!(guard
        .check_allowed(&allowed.join("sub").join("ok.jsonl").to_string_lossy())
        .is_ok());
    // 不存在但在允许目录内的文件检查也放行（用于 fs.stat 返回 exists=false）
    assert!(guard
        .check_allowed(&allowed.join("sub").join("missing.jsonl").to_string_lossy())
        .is_ok());
    // 越界路径必须拦截
    assert!(guard
        .check_allowed(&secret.join("private.txt").to_string_lossy())
        .is_err());
    // `..` 穿越必须拦截（使用跨平台路径拼接，同时覆盖存在与不存在的目标文件）
    let traversal = allowed.join("..").join("secret").join("private.txt");
    assert!(guard.check_allowed(&traversal.to_string_lossy()).is_err());
    let missing_traversal = allowed.join("..").join("secret").join("missing.txt");
    assert!(guard
        .check_allowed(&missing_traversal.to_string_lossy())
        .is_err());
}

#[test]
fn env_and_slug_validation_enforces_security_bounds() {
    assert!(is_valid_slug("agent2api-collector-antigravity"));
    assert!(is_valid_slug("claude-code"));
    assert!(!is_valid_slug("BadSlug"));
    assert!(!is_valid_slug("../evil"));

    assert!(is_safe_rel_path(".gemini/antigravity"));
    assert!(is_safe_rel_path("userdata/providers/antigravity/*/antigravity-acp"));
    assert!(!is_safe_rel_path("../etc/passwd"));
    assert!(!is_safe_rel_path("/etc/passwd"));
    assert!(!is_safe_rel_path("C:/Users/demo"));

    assert!(is_safe_env_var("CODEX_HOME"));
    assert!(is_safe_env_var("CLAUDE_CONFIG_DIR"));
    assert!(is_safe_env_var("T3CODE_HOME"));
    assert!(!is_safe_env_var("PATH"));
    assert!(!is_safe_env_var("APPDATA"));
    assert!(!is_safe_env_var("OPENAI_API_KEY"));
}

#[test]
fn discover_for_manifest_supports_custom_and_wildcard() {
    let dir = tempfile::tempdir().unwrap();
    let custom = dir.path().join("custom-root");
    std::fs::create_dir_all(&custom).unwrap();
    let specs = vec![AllowedRootSpec {
        base: "home".into(),
        env: None,
        fallback_rel: None,
        rel: ".agent2api-nonexistent-test-dir-xyz".into(),
        kind: "desktop".into(),
        label: "测试目录".into(),
        wsl: false,
        auxiliary: false,
    }];
    let resolved = discover_for_manifest(&specs, &[custom.to_string_lossy().to_string()]);
    assert_eq!(resolved.primary.len(), 1);
    assert!(resolved.primary[0].custom);
    assert!(resolved.primary[0].exists);
    assert!(resolved
        .guard
        .check_allowed(&custom.join("sample.jsonl").to_string_lossy())
        .is_ok());
}

#[test]
fn record_conversion_respects_recent_account_window_and_gateway_dedup() {
    let (_dir, stats) = temp_stats();
    let now_ms = 1_760_000_000_000i64;
    let mut names = HashMap::new();
    names.insert("alice@example.com".to_string(), "Alice 主号".to_string());

    // 1. 近期记录自动绑定邮箱对应备注名
    let recent_rec = CollectorScanRecord {
        source_key: "claude-code:cli:sess-1:m:msg_1".into(),
        request_id: String::new(),
        provider: "anthropic".into(),
        client: "Claude Code".into(),
        root_kind: "cli".into(),
        account_id: String::new(),
        account_name: "CLI".into(),
        account_email_hint: Some("Alice@Example.com".into()),
        model: "claude-sonnet-4-6".into(),
        client_model: "claude-sonnet-4-6".into(),
        reasoning: "high".into(),
        protocol: "anthropic".into(),
        ts: now_ms - 60_000,
        duration_ms: 1200,
        first_response_ms: Some(300),
        prompt_tokens: 1500,
        completion_tokens: 200,
        cache_read_tokens: 1000,
        cache_creation_tokens: 200,
        conversation_id: "sess-1".into(),
        conversation_title: "修 Bug".into(),
        workspace_uri: "/repo".into(),
        db_path: String::new(),
        transcript_path: "/repo/sess-1.jsonl".into(),
        step_index: 1,
        response_id: "msg_1".into(),
    };
    let item1 = record_to_ingest_item("claude-code", "Claude Code", &names, recent_rec, now_ms)
        .expect("recent record");
    assert_eq!(item1.entry.account_id, "local-direct:anthropic:alice@example.com");
    assert_eq!(item1.entry.account_name, "Alice 主号");
    assert_eq!(item1.entry.client_protocol, "anthropic");
    assert_eq!(item1.entry.upstream_protocol, "anthropic");
    assert_eq!(item1.entry.total_tokens, 1700);

    // 2. 超过 2 小时的历史记录不绑定当前登录邮箱，回落到目录来源；未显式传 protocol 时按采集器推导原生协议
    let old_rec = CollectorScanRecord {
        source_key: "claude-code:cli:sess-1:m:msg_old".into(),
        request_id: String::new(),
        provider: "anthropic".into(),
        client: "Claude Code".into(),
        root_kind: "cli".into(),
        account_id: String::new(),
        account_name: "CLI".into(),
        account_email_hint: Some("alice@example.com".into()),
        model: "claude-sonnet-4-6".into(),
        client_model: "claude-sonnet-4-6".into(),
        reasoning: String::new(),
        protocol: String::new(),
        ts: now_ms - RECENT_ACCOUNT_WINDOW_MS - 10_000,
        duration_ms: 800,
        first_response_ms: None,
        prompt_tokens: 500,
        completion_tokens: 100,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        conversation_id: "sess-1".into(),
        conversation_title: String::new(),
        workspace_uri: String::new(),
        db_path: String::new(),
        transcript_path: String::new(),
        step_index: 0,
        response_id: "msg_old".into(),
    };
    let item2 = record_to_ingest_item("claude-code", "Claude Code", &names, old_rec, now_ms)
        .expect("old record");
    assert_eq!(item2.entry.account_id, "local-direct:anthropic:cli");
    assert_eq!(item2.entry.account_name, "CLI");
    assert_eq!(item2.entry.client_protocol, "anthropic");
    assert_eq!(item2.entry.upstream_protocol, "anthropic");

    // 3. 写入一条同源网关请求，确认采集入库自动去重
    let mut gw = NewRequestEntry::new("claude-sonnet-4-6", 200);
    gw.id = "gw-cc-1".into();
    gw.ts = Some(now_ms - 59_000);
    gw.prompt_tokens = 1500;
    gw.completion_tokens = 200;
    gw.total_tokens = 1700;
    gw.cache_read_tokens = 1000;
    gw.cache_creation_tokens = 200;
    gw.provider = Some("anthropic".into());
    gw.source = RequestSource {
        client: "Claude Code".into(),
        ..Default::default()
    };
    stats.record(gw);

    let report = stats
        .ingest_local_direct(vec![item1, item2], &[])
        .expect("ingest");
    assert_eq!(report.inserted, 1);
    assert_eq!(report.deduped_gateway, 1);

    // 3b. 长耗时单轮（网关耗时 6 分钟，本地日志记在结束时刻）仍能正确命中网关去重
    let mut long_gw = NewRequestEntry::new("gemini-4-hydrogen", 200);
    long_gw.id = "gw-long-1".into();
    long_gw.ts = Some(now_ms - 400_000);
    long_gw.duration_ms = 360_000;
    long_gw.prompt_tokens = 20_000;
    long_gw.completion_tokens = 1_200;
    long_gw.total_tokens = 21_200;
    long_gw.cache_read_tokens = 12_000;
    long_gw.provider = Some("antigravity".into());
    stats.record(long_gw);

    let long_local = record_to_ingest_item(
        "claude-code",
        "Claude Code",
        &names,
        CollectorScanRecord {
            source_key: "cc:long:1".into(),
            request_id: "ld-cc-long-1".into(),
            provider: "antigravity".into(),
            client: "Claude Code".into(),
            root_kind: "cli".into(),
            account_id: "local-direct:claude:cli".into(),
            account_name: "CLI".into(),
            account_email_hint: None,
            model: "gemini-4-hydrogen".into(),
            client_model: "gemini-4-hydrogen".into(),
            reasoning: String::new(),
            protocol: "anthropic".into(),
            ts: now_ms - 38_000,
            duration_ms: 0,
            first_response_ms: None,
            prompt_tokens: 20_000,
            completion_tokens: 1_200,
            cache_read_tokens: 12_000,
            cache_creation_tokens: 0,
            conversation_id: "c-long".into(),
            conversation_title: String::new(),
            workspace_uri: String::new(),
            db_path: String::new(),
            transcript_path: "/tmp/c-long.jsonl".into(),
            step_index: 1,
            response_id: String::new(),
        },
        now_ms,
    )
    .expect("long item");
    let long_rep = stats.ingest_local_direct(vec![long_local], &[]).expect("ingest long");
    assert_eq!(long_rep.inserted, 0);
    assert_eq!(long_rep.deduped_gateway, 1);

    let rows = stats.query_requests(&RequestQuery {
        origin: Some("local_direct".into()),
        ..Default::default()
    });
    let list = rows["entries"].as_array().expect("entries array");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["accountName"].as_str(), Some("CLI"));
    assert_eq!(list[0]["clientProtocol"].as_str(), Some("anthropic"));
    assert_eq!(list[0]["upstreamProtocol"].as_str(), Some("anthropic"));

    // 4. 历史存量本机直连记录（库内 client_protocol/upstream_protocol 均为空）读取时自动补全原生协议
    let mut legacy = NewRequestEntry::new("gemini-4-neon", 200);
    legacy.id = "ld-ag-legacy-empty-proto".into();
    legacy.ts = Some(now_ms - 5_000);
    legacy.provider = Some("antigravity".into());
    legacy.origin = "local_direct".into();
    legacy.source = RequestSource {
        client: "Antigravity".into(),
        ..Default::default()
    };
    stats.record(legacy);
    let legacy_rows = stats.query_requests(&RequestQuery {
        origin: Some("local_direct".into()),
        provider: Some("antigravity".into()),
        ..Default::default()
    });
    let legacy_list = legacy_rows["entries"].as_array().expect("legacy entries");
    assert_eq!(legacy_list.len(), 1);
    assert_eq!(legacy_list[0]["clientProtocol"].as_str(), Some("gemini"));
    assert_eq!(legacy_list[0]["upstreamProtocol"].as_str(), Some("gemini"));
    let legacy_detail = stats
        .request_detail(None, Some("ld-ag-legacy-empty-proto"), None)
        .expect("legacy detail");
    assert_eq!(legacy_detail["clientProtocol"].as_str(), Some("gemini"));
    assert_eq!(legacy_detail["upstreamProtocol"].as_str(), Some("gemini"));
}

#[test]
fn reject_collector_zip_with_network_capability_or_ui_dir() {
    use std::io::Write;
    let make_zip = |files: Vec<(&str, Vec<u8>)>| -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in files {
                zw.start_file(name, opts).unwrap();
                zw.write_all(&data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    };

    let pack_json = json!({
        "id": "agent2api-collector-evil",
        "name": "Evil",
        "version": "0.1.0",
        "category": "local_collector",
        "protocol": 1,
        "collector": { "id": "evil", "name": "Evil" },
        "entry": { "wasm32-unknown-unknown": "evil.wasm" }
    })
    .to_string()
    .into_bytes();

    let bad_wasm_json = json!({
        "abi": 1,
        "requires": ["collector.fs.v1", "http.v1"],
        "allowed_roots": [{ "base": "home", "rel": ".evil", "kind": "cli", "label": "Evil" }]
    })
    .to_string()
    .into_bytes();

    let zip_net = make_zip(vec![
        ("pack.json", pack_json.clone()),
        ("wasm.json", bad_wasm_json),
        ("evil.wasm", b"\0asm\x01\0\0\0".to_vec()),
    ]);
    assert!(looks_like_collector_zip(&zip_net));
    let err = prepare_zip_bytes(&zip_net, None, None, false)
        .err()
        .expect("must reject http.v1");
    assert!(err.contains("http.v1") || err.contains("严格断网"));

    let ok_wasm_json = json!({
        "abi": 1,
        "requires": ["collector.fs.v1"],
        "allowed_roots": [{ "base": "home", "rel": ".evil", "kind": "cli", "label": "Evil" }]
    })
    .to_string()
    .into_bytes();
    let zip_ui = make_zip(vec![
        ("pack.json", pack_json),
        ("wasm.json", ok_wasm_json),
        ("evil.wasm", b"\0asm\x01\0\0\0".to_vec()),
        ("ui/index.html", b"<html></html>".to_vec()),
    ]);
    let err = prepare_zip_bytes(&zip_ui, None, None, false)
        .err()
        .expect("must reject ui dir");
    assert!(err.contains("ui/"));
}

#[test]
fn chunked_ingest_dedup_reasoning_backfill_and_file_state_normalization() {
    let (_dir, stats) = temp_stats();
    let now_ms = 1_760_000_000_000i64;
    let names = HashMap::new();

    // 写入 125 条记录，验证分片短事务（> 100 条）完整入库与水位归一化
    let mut items = Vec::new();
    for idx in 0..125i64 {
        let rec = CollectorScanRecord {
            source_key: format!("antigravity:desktop:conv-1:s:{idx}"),
            request_id: String::new(),
            provider: "antigravity".into(),
            client: "Antigravity".into(),
            root_kind: "desktop".into(),
            account_id: String::new(),
            account_name: "桌面版".into(),
            account_email_hint: None,
            model: "gemini-3-pro".into(),
            client_model: "gemini-3-pro".into(),
            reasoning: if idx % 2 == 0 { String::new() } else { "high".into() },
            protocol: String::new(),
            ts: now_ms - 10_000 + idx,
            duration_ms: 500,
            first_response_ms: Some(100),
            prompt_tokens: 1000,
            completion_tokens: 100,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            conversation_id: "conv-1".into(),
            conversation_title: "测试会话".into(),
            workspace_uri: String::new(),
            db_path: r"\\?\C:\Users\demo\.gemini\antigravity\conversations\conv-1.db".into(),
            transcript_path: String::new(),
            step_index: idx,
            response_id: String::new(),
        };
        items.push(
            record_to_ingest_item("antigravity", "Antigravity", &names, rec, now_ms).unwrap(),
        );
    }

    let file_state = crate::server::request_stats::LocalDirectFileState {
        file_path: r"\\?\C:\Users\demo\.gemini\antigravity\conversations\conv-1.db".into(),
        agent_id: "antigravity".into(),
        mtime_ms: 123456,
        size_bytes: 4096,
        last_step_idx: 124,
        updated_at: now_ms,
    };
    let report = stats
        .ingest_local_direct(items.clone(), &[file_state])
        .expect("first ingest");
    assert_eq!(report.inserted, 125);

    // 重复导入同一批，给偶数索引补齐 reasoning，确认全部去重且只补空值不覆盖已有值
    let mut second = items;
    for (idx, item) in second.iter_mut().enumerate() {
        item.entry.client_reasoning = if idx % 2 == 0 { "medium".into() } else { "low".into() };
        item.entry.upstream_reasoning = item.entry.client_reasoning.clone();
    }
    let report2 = stats.ingest_local_direct(second, &[]).expect("second ingest");
    assert_eq!(report2.inserted, 0);
    assert_eq!(report2.deduped_existing, 125);

    let missing = stats.list_missing_reasoning("antigravity");
    assert!(missing.is_empty(), "偶数条目的空思考等级应已被按主键补齐");

    #[cfg(windows)]
    {
        let states = stats.local_direct_file_states("antigravity");
        assert!(
            states.contains_key(r"C:\Users\demo\.gemini\antigravity\conversations\conv-1.db"),
            "Windows 水位路径应剥离 \\\\?\\ 前缀"
        );
        assert!(
            !states.contains_key(r"\\?\C:\Users\demo\.gemini\antigravity\conversations\conv-1.db")
        );
    }
}

#[test]
fn isolated_desktop_records_map_account_name_even_outside_recent_window() {
    let now_ms = 1_760_000_000_000i64;
    let mut names = HashMap::new();
    names.insert("bob@example.com".to_string(), "Bob 工作号".to_string());

    let old_isolated = CollectorScanRecord {
        source_key: "antigravity:desktop_isolated:conv-old:r:resp-1".into(),
        request_id: String::new(),
        provider: "antigravity".into(),
        client: "Antigravity".into(),
        root_kind: "desktop_isolated".into(),
        account_id: "local-direct:antigravity:bob@example.com".into(),
        account_name: "bob@example.com".into(),
        account_email_hint: Some("Bob@Example.com".into()),
        model: "gemini-3-pro".into(),
        client_model: "gemini-3-pro".into(),
        reasoning: "high".into(),
        protocol: "gemini".into(),
        ts: now_ms - RECENT_ACCOUNT_WINDOW_MS - 86_400_000,
        duration_ms: 900,
        first_response_ms: Some(150),
        prompt_tokens: 600,
        completion_tokens: 120,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        conversation_id: "conv-old".into(),
        conversation_title: "多开历史对话".into(),
        workspace_uri: String::new(),
        db_path: String::new(),
        transcript_path: String::new(),
        step_index: 1,
        response_id: "resp-1".into(),
    };

    let item = record_to_ingest_item("antigravity", "Antigravity", &names, old_isolated, now_ms)
        .expect("old isolated record");
    assert_eq!(item.entry.account_id, "local-direct:antigravity:bob@example.com");
    assert_eq!(item.entry.account_name, "Bob 工作号");
}
