use super::super::{registry, ConfigFormat};
use super::*;
use crate::test_support;

fn change(path: &Path, before: Option<&[u8]>, after: Option<&[u8]>) -> Change {
    if let Some(bytes) = before {
        std::fs::write(path, bytes).unwrap();
    }
    let mut change = Change::load(path.to_path_buf()).unwrap();
    change.after = after.map(<[u8]>::to_vec);
    change
}

fn plan(changes: Vec<Change>) -> clients::Plan {
    clients::Plan {
        changes,
        warnings: Vec::new(),
        profile: Profile {
            id: "test-profile".into(),
            kind: "relay".into(),
            ..Default::default()
        },
        operation: "apply".into(),
    }
}

#[test]
fn apply_then_restore_preserves_original_bytes_and_removes_created_files() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::apply_then_restore_preserves_original_bytes_and_removes_created_files"
        ),
        || {
            let home = crate::paths::config_dir();
            let path = home.join("config.json");
            let extra = home.join("auth.json");
            let before = b"{\n  \"model\": \"old\", \"future\": true\n}\n";
            let plan = plan(vec![
                change(
                    &path,
                    Some(before),
                    Some(br#"{"model":"new","future":true}"#),
                ),
                change(&extra, None, Some(br#"{"api_key":"private-token"}"#)),
            ]);
            let def = registry::find("claude-code").unwrap();
            let token = preview::create_restore(def.id, &plan).unwrap()["token"]
                .as_str()
                .unwrap()
                .to_string();
            apply_plan(def, &path, &plan, &token).unwrap();
            assert_eq!(files::read(&path).unwrap(), plan.changes[0].after);
            assert!(extra.is_file());
            let view = restore_preview(def, &path, false).unwrap();
            restore(def, &path, false, view["token"].as_str().unwrap()).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(!extra.exists());
            assert_eq!(applied_status(def.id, &path).unwrap()["canUndo"], false);
        },
    );
}

#[test]
fn external_edit_after_preview_is_preserved_and_no_other_file_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    let changes = vec![
        change(&first, Some(b"original-one"), Some(b"planned-one")),
        change(&second, Some(b"original-two"), Some(b"planned-two")),
    ];
    std::fs::write(&second, b"user-edited").unwrap();
    assert!(commit(&changes).is_err());
    assert_eq!(std::fs::read(&first).unwrap(), b"original-one");
    assert_eq!(std::fs::read(&second).unwrap(), b"user-edited");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn restore_refuses_to_overwrite_a_new_user_edit() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::restore_refuses_to_overwrite_a_new_user_edit"
        ),
        || {
            let home = crate::paths::config_dir();
            let path = home.join("config.json");
            let plan = plan(vec![change(
                &path,
                Some(br#"{"model":"old"}"#),
                Some(br#"{"model":"applied"}"#),
            )]);
            let def = registry::find("claude-code").unwrap();
            let token = preview::create_restore(def.id, &plan).unwrap()["token"]
                .as_str()
                .unwrap()
                .to_string();
            apply_plan(def, &path, &plan, &token).unwrap();
            std::fs::write(&path, br#"{"model":"user-edited"}"#).unwrap();
            assert!(restore_preview(def, &path, false).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), br#"{"model":"user-edited"}"#);
            assert_eq!(
                applied_status(def.id, &path).unwrap()["modifiedExternally"],
                true
            );
        },
    );
}

#[test]
fn rollback_restores_only_files_still_matching_the_applied_content() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    let changes = vec![
        change(&first, Some(b"original"), Some(b"applied")),
        change(&second, None, Some(b"created")),
    ];
    commit(&changes).unwrap();
    std::fs::write(&first, b"user-edited").unwrap();
    assert!(rollback(&changes).is_err());
    assert_eq!(std::fs::read(&first).unwrap(), b"user-edited");
    assert!(!second.exists());
}

#[test]
fn confirmation_cannot_be_reused_after_changing_the_plan_or_client() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut plan = plan(vec![change(
        &path,
        Some(b"{}"),
        Some(br#"{"model":"new"}"#),
    )]);
    let token = preview::create_restore("claude-code", &plan).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(preview::verify(&plan, "claude-code", &token).is_ok());
    assert!(preview::verify(&plan, "codex", &token).is_err());
    plan.changes[0].after = Some(br#"{"model":"other"}"#.to_vec());
    assert!(preview::verify(&plan, "claude-code", &token).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
}

#[test]
fn jsonc_and_toml_edits_preserve_unrelated_fields_and_comments() {
    for (format, original) in [
        (ConfigFormat::Jsonc, "{\n  // keep this comment\n  \"model\": \"old\",\n  \"future\": {\"enabled\": true}\n}\n"),
        (ConfigFormat::Toml, "# keep this comment\nmodel = \"old\"\n[future]\nenabled = true\n"),
    ] {
        let mut desired = files::parse(format, original).unwrap();
        desired["model"] = json!("new");
        let rendered = files::render(format, original, &desired).unwrap();
        let text = std::str::from_utf8(&rendered).unwrap();
        assert!(text.contains("keep this comment"));
        assert_eq!(files::parse(format, text).unwrap(), desired);
        assert_eq!(desired["future"]["enabled"], true);
    }
}

#[test]
fn secret_values_do_not_leak_into_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let plan = plan(vec![change(&path, Some(b"{}"), Some(br#"{"api_key":"private-token","nested":{"password":"private-password"},"max_tokens":123}"#))]);
    let view = preview::plan_view(&plan).unwrap().to_string();
    assert!(!view.contains("private-token"));
    assert!(!view.contains("private-password"));
    assert!(view.contains("123"));
}

#[test]
fn latest_active_skips_restored_commits_and_resolves_newest_backup() {
    test_support::isolated(
        concat!(
            module_path!(),
            "::latest_active_skips_restored_commits_and_resolves_newest_backup"
        ),
        || {
            let home = crate::paths::config_dir();
            let path = home.join("config.json");
            let def = registry::find("claude-code").unwrap();

            let p1 = plan(vec![change(&path, Some(br#"{"v":1}"#), Some(br#"{"v":2}"#))]);
            let t1 = preview::create_restore(def.id, &p1).unwrap()["token"]
                .as_str()
                .unwrap()
                .to_string();
            apply_plan(def, &path, &p1, &t1).unwrap();
            let s1 = applied_status(def.id, &path).unwrap();
            assert_eq!(s1["canUndo"], true);

            let restore_token = restore_preview(def, &path, false).unwrap()["token"]
                .as_str()
                .unwrap()
                .to_string();
            restore(def, &path, false, &restore_token).unwrap();
            assert_eq!(applied_status(def.id, &path).unwrap()["canUndo"], false);

            let p2 = plan(vec![change(&path, Some(br#"{"v":1}"#), Some(br#"{"v":3}"#))]);
            let t2 = preview::create_restore(def.id, &p2).unwrap()["token"]
                .as_str()
                .unwrap()
                .to_string();
            apply_plan(def, &path, &p2, &t2).unwrap();
            let s2 = applied_status(def.id, &path).unwrap();
            assert_eq!(s2["canUndo"], true);
            assert_ne!(s2["backupId"], s1["backupId"]);
            let pre_scanned = backups::scan_directory().unwrap();
            assert_eq!(
                applied_status_with_ids(def.id, &path, Some(&pre_scanned)).unwrap()["backupId"],
                s2["backupId"]
            );
        },
    );
}

#[test]
fn source_override_restores_redacted_secrets_and_rejects_invalid_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let before = b"model = \"old\"\n[model_providers.agent2api]\nexperimental_bearer_token = \"sk-real-secret\"\n";
    let planned_after = b"model = \"new\"\n[model_providers.agent2api]\nexperimental_bearer_token = \"sk-real-secret\"\n";
    let mut p = plan(vec![change(&path, Some(before), Some(planned_after))]);
    let def = registry::find("codex").unwrap();

    // 1. 用户在脱敏预览文本上修改 model 并追加自定义字段，未动的密钥占位符应无损还原为 sk-real-secret
    let edited = "model = \"custom-model\"\napproval_policy = \"never\"\n[model_providers.agent2api]\nexperimental_bearer_token = \"••••••••\"\n";
    let overrides = vec![super::super::source_edit::SourceOverride {
        path: path.display().to_string(),
        text: edited.into(),
    }];
    super::super::source_edit::apply_overrides(def, &path, &mut p, &overrides).unwrap();
    let final_text = std::str::from_utf8(p.changes[0].after.as_deref().unwrap()).unwrap();
    assert!(final_text.contains("custom-model"));
    assert!(final_text.contains("approval_policy = \"never\""));
    assert!(final_text.contains("sk-real-secret"));
    assert!(!final_text.contains("••••••••"));

    // 2. 语法错误必须直接被拒绝
    let bad = vec![super::super::source_edit::SourceOverride {
        path: path.display().to_string(),
        text: "model = \"unterminated\n".into(),
    }];
    assert!(super::super::source_edit::apply_overrides(def, &path, &mut p, &bad).is_err());

    // 3. 计划外文件路径必须直接被拒绝
    let outside = vec![super::super::source_edit::SourceOverride {
        path: dir.path().join("evil.toml").display().to_string(),
        text: "model = \"x\"\n".into(),
    }];
    assert!(super::super::source_edit::apply_overrides(def, &path, &mut p, &outside).is_err());
}

#[test]
fn classify_warnings_filters_boilerplate_and_detects_codex_conflicts() {
    let def = registry::find("codex").unwrap();
    let warnings = vec![
        def.note.to_string(),
        "模型能力来自网关目录；此客户端没有对应配置项的能力不会写入，其余字段按模型分别保存。".into(),
        "Codex 的模型目录在启动时加载；重启后可切换全部已选模型，原有外部目录文件不会被覆盖。".into(),
        "请确认启动 Codex 的环境中已设置 OPENAI_API_KEY；本页不会修改系统环境变量。".into(),
        "模型 ID gpt-5 已存在，确认后将用当前配置覆盖该条目；如需保留，请返回编辑并改用其他模型 ID。".into(),
    ];
    let (confirm, notices) = super::super::source_edit::classify_warnings(&warnings, def.note);
    assert_eq!(confirm.len(), 1);
    assert!(confirm[0].contains("覆盖该条目"));
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("OPENAI_API_KEY"));

    let dir = tempfile::tempdir().unwrap();
    let codex_cfg = dir.path().join("config.toml");
    std::fs::write(&codex_cfg, "model = \"gpt-5\"\nmodel_context_window = 128000\n").unwrap();
    let conflicts = super::super::source_edit::detect_conflicts(def, &codex_cfg);
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].contains("全局上下文"));
}
