use super::*;
use serde_json::json;

fn database() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    schema::migrate(&conn).unwrap();
    conn
}

#[test]
fn saving_settings_removes_deleted_settings_but_preserves_reserved_state() {
    let conn = database();
    for key in schema::RESERVED_KV_KEYS {
        conn.execute("INSERT INTO kv(key,value) VALUES (?1,'\"keep\"')", [key])
            .unwrap();
    }
    conn.execute(
        "INSERT INTO kv(key,value) VALUES ('old-setting','true')",
        [],
    )
    .unwrap();
    let raw = json!({"new-setting":42}).as_object().unwrap().clone();
    write_conn(&conn, &raw).unwrap();
    assert_eq!(read_conn(&conn).unwrap(), raw);
    for key in schema::RESERVED_KV_KEYS {
        let value: String = conn
            .query_row("SELECT value FROM kv WHERE key=?1", [key], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "\"keep\"", "{key}");
    }
}

#[test]
fn reserved_key_collision_rolls_back_all_setting_changes() {
    let conn = database();
    conn.execute("INSERT INTO kv(key,value) VALUES ('original','true')", [])
        .unwrap();
    let mut raw = json!({"a-new-setting":42}).as_object().unwrap().clone();
    raw.insert("panelAdmin".into(), json!({"username":"overwrite"}));
    assert!(write_conn(&conn, &raw).is_err());
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"original":true}).as_object().unwrap().clone()
    );
    assert!(conn.is_autocommit());
}

#[test]
fn partial_write_failure_does_not_leave_half_saved_configuration() {
    let conn = database();
    conn.execute_batch("INSERT INTO kv(key,value) VALUES ('original','true'); CREATE TRIGGER reject_setting BEFORE INSERT ON kv WHEN NEW.key='b-fail' BEGIN SELECT RAISE(ABORT,'injected failure'); END;").unwrap();
    let raw = json!({"a-first":1,"b-fail":2}).as_object().unwrap().clone();
    assert!(write_conn(&conn, &raw).is_err());
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"original":true}).as_object().unwrap().clone()
    );
}

#[test]
fn migration_data_and_completion_marker_commit_together() {
    let conn = database();
    conn.execute_batch("INSERT INTO kv(key,value) VALUES ('existing','true'); CREATE TRIGGER reject_marker BEFORE INSERT ON kv WHEN NEW.key='configMigrated' BEGIN SELECT RAISE(ABORT,'injected failure'); END;").unwrap();
    let raw = json!({"imported":1}).as_object().unwrap().clone();
    assert!(import_conn(&conn, &raw, KEY_CONFIG_MIGRATED).is_err());
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"existing":true}).as_object().unwrap().clone()
    );
    assert!(!marker_present_conn(&conn, KEY_CONFIG_MIGRATED).unwrap());
    conn.execute_batch("DROP TRIGGER reject_marker;").unwrap();
    import_conn(&conn, &raw, KEY_CONFIG_MIGRATED).unwrap();
    assert!(marker_present_conn(&conn, KEY_CONFIG_MIGRATED).unwrap());
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"existing":true,"imported":1})
            .as_object()
            .unwrap()
            .clone()
    );
}

#[test]
fn single_key_upsert_updates_target_without_touching_other_or_reserved_keys() {
    let conn = database();
    conn.execute_batch(
        "INSERT INTO kv(key,value) VALUES ('panelAdmin','\"keep\"'), ('port','3065'), ('debugMode','false');",
    )
    .unwrap();
    upsert(&conn, "debugMode", &json!(true)).unwrap();
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"port": 3065, "debugMode": true}).as_object().unwrap().clone()
    );
    let reserved: String = conn
        .query_row("SELECT value FROM kv WHERE key='panelAdmin'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(reserved, "\"keep\"");
}

#[test]
fn stale_keys_never_deletes_protected_keys_but_allows_explicit_empty_update() {
    let conn = database();
    let api_keys = json!([{"id": "k1", "key": "enc1:secret"}]);
    let custom_providers = json!([{"id": "p1", "name": "Custom"}]);
    let initial = json!({
        "apiKeys": api_keys,
        "customProviders": custom_providers,
        "old-setting": true
    })
    .as_object()
    .unwrap()
    .clone();
    write_conn(&conn, &initial).unwrap();

    // 残缺快照缺失受保护键：只删除普通过期键并返回，受保护键完好保留
    let partial = json!({"new-setting": 42}).as_object().unwrap().clone();
    let deleted = write_conn(&conn, &partial).unwrap();
    assert_eq!(deleted, vec!["old-setting".to_string()]);
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({
            "apiKeys": api_keys,
            "customProviders": custom_providers,
            "new-setting": 42
        })
        .as_object()
        .unwrap()
        .clone()
    );

    // 显式写入 apiKeys: [] 时允许正常覆盖清空
    let explicit_empty = json!({"apiKeys": []}).as_object().unwrap().clone();
    let deleted = write_conn(&conn, &explicit_empty).unwrap();
    assert_eq!(deleted, vec!["new-setting".to_string()]);
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({
            "apiKeys": [],
            "customProviders": custom_providers
        })
        .as_object()
        .unwrap()
        .clone()
    );
}

#[test]
fn write_key_and_remove_updates_api_keys_and_cleans_legacy_key_without_touching_others() {
    let conn = database();
    conn.execute_batch(
        "INSERT INTO kv(key,value) VALUES ('panelAdmin','\"keep\"'), ('port','3065'), ('apiKey','\"enc1:legacy\"'), ('apiKeys','[]');",
    )
    .unwrap();
    let new_list = json!([{"id": "k1", "key": "enc1:new"}]);
    write_key_and_remove_conn(&conn, "apiKeys", &new_list, "apiKey").unwrap();
    assert_eq!(
        read_conn(&conn).unwrap(),
        json!({"port": 3065, "apiKeys": new_list})
            .as_object()
            .unwrap()
            .clone()
    );
    let reserved: String = conn
        .query_row("SELECT value FROM kv WHERE key='panelAdmin'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(reserved, "\"keep\"");

    // 若 remove_key 为保留键则拒绝删除
    write_key_and_remove_conn(&conn, "apiKeys", &new_list, "panelAdmin").unwrap();
    let reserved_after: String = conn
        .query_row("SELECT value FROM kv WHERE key='panelAdmin'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(reserved_after, "\"keep\"");
}

#[test]
fn read_conn_report_tolerates_blobs_and_skips_reserved_without_reading_value() {
    let conn = database();
    let invalid_bytes = vec![0xFFu8, 0xFE, 0x00, 0x80];
    let utf8_blob = br#"{"enabled":true}"#.to_vec();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["agentProfiles", invalid_bytes],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["utf8-blob-setting", utf8_blob],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["bad-blob-setting", vec![0xFFu8, 0xFE]],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["normal-setting", "\"ok\""],
    )
    .unwrap();

    let (raw, skipped_keys) = read_conn_report(&conn).unwrap();
    assert_eq!(
        raw,
        json!({
            "normal-setting": "ok",
            "utf8-blob-setting": { "enabled": true }
        })
        .as_object()
        .unwrap()
        .clone()
    );
    assert_eq!(skipped_keys, vec!["bad-blob-setting".to_string()]);
}

#[test]
fn heal_kv_utf8_blobs_converts_valid_utf8_blobs_in_place_and_leaves_binary_alone() {
    let conn = database();
    let utf8_text = "{\"nested\":\"中文\",\"flag\":true}";
    let raw_binary = vec![0xFFu8, 0x00, 0xFE];
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["blob-json", utf8_text.as_bytes().to_vec()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES (?1,?2)",
        rusqlite::params!["blob-binary", raw_binary],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv(key,value) VALUES ('already-text','123')",
        [],
    )
    .unwrap();

    let fixed = crate::server::db::heal_kv_utf8_blobs(&conn).unwrap();
    assert_eq!(fixed, 1);

    let (kind, value): (String, String) = conn
        .query_row(
            "SELECT typeof(value), value FROM kv WHERE key='blob-json'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kind, "text");
    assert_eq!(value, utf8_text);

    let (bin_kind, bin_value): (String, Vec<u8>) = conn
        .query_row(
            "SELECT typeof(value), value FROM kv WHERE key='blob-binary'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(bin_kind, "blob");
    assert_eq!(bin_value, raw_binary);

    // 幂等：再次执行不再改写任何行
    assert_eq!(crate::server::db::heal_kv_utf8_blobs(&conn).unwrap(), 0);
}

#[test]
fn degraded_save_raw_refuses_full_writeback_and_preserves_existing_keys() {
    let (db, _guard) = crate::server::db::test_temp::TempDb::open("config-degraded-guard");
    let initial = json!({
        "old-setting": true,
        "keep-me": "value"
    })
    .as_object()
    .unwrap()
    .clone();
    assert!(super::super::store::save_raw_with_degraded(
        Some(&db),
        &initial,
        false
    ));

    let partial = json!({ "new-setting": 42 }).as_object().unwrap().clone();
    assert!(!super::super::store::save_raw_with_degraded(
        Some(&db),
        &partial,
        true
    ));
    let stored = db.with(read_conn).unwrap().unwrap();
    assert_eq!(stored, initial);

    // 正对照：非降级态正常执行整份写回与过期键清理
    assert!(super::super::store::save_raw_with_degraded(
        Some(&db),
        &partial,
        false
    ));
    let stored_after = db.with(read_conn).unwrap().unwrap();
    assert_eq!(stored_after, partial);
}
