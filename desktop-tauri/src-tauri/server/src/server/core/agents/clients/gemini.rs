use super::super::{
    files::{self, Change},
    Profile,
};
use super::{remove, set};
use serde_json::{json, Value};
use std::path::Path;

pub fn read(path: &Path, value: &Value) -> Result<Vec<Profile>, String> {
    if !value.is_object() {
        return Err("Gemini settings.json 必须是对象".into());
    }
    let env = files::read(&path.with_file_name(".env"))?;
    let text = files::text(env.as_deref())?;
    let mut profile = Profile::new(
        "gemini-current",
        "Gemini CLI 当前配置",
        "gemini",
        &env_value(&text, "GOOGLE_GEMINI_BASE_URL").unwrap_or_default(),
    );
    profile.model = value
        .pointer("/model/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .into();
    if profile.model.is_empty() {
        profile.model = env_value(&text, "GEMINI_MODEL").unwrap_or_default();
    }
    profile.api_key = env_value(&text, "GEMINI_API_KEY").unwrap_or_default();
    if profile.base_url.is_empty() && profile.model.is_empty() && profile.api_key.is_empty() { return Ok(Vec::new()); }
    profile.native.settings =
        json!({ "model": value.get("model"), "security": value.get("security") });
    profile.native.auth = value
        .pointer("/security/auth/selectedType")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(vec![profile])
}

pub fn write(
    path: &Path,
    value: &mut Value,
    profile: &Profile,
    warnings: &mut Vec<String>,
) -> Result<Vec<Change>, String> {
    let mut change = Change::load(path.with_file_name(".env"))?;
    let original = files::text(change.before.as_deref())?;
    let mut updates = vec![
        ("GOOGLE_GEMINI_BASE_URL", Some(profile.base_url.clone())),
        ("GEMINI_MODEL", None),
    ];
    let key = super::super::validate::credential(profile)?;
    if let Some(key) = key {
        updates.push(("GEMINI_API_KEY", Some(key)));
    }
    if profile.auth_mode == "preserve" && profile.base_url.is_empty() {
        updates[0].1 = None;
        if let Some(auth) = profile.native.auth.as_str() {
            set(value, &["security", "auth", "selectedType"], json!(auth))?;
        }
    } else {
        set(
            value,
            &["security", "auth", "selectedType"],
            json!("gemini-api-key"),
        )?;
    }
    if profile.model.is_empty() {
        remove(value, &["model", "name"]);
    } else {
        set(value, &["model", "name"], json!(profile.model))?;
    }
    let rendered = merge_env(&original, &updates)?;
    change.after = Some(rendered.into_bytes());
    warnings.push(
        "同时修改 settings.json 与 .env；已有 shell 环境变量或项目 .env 可能覆盖此配置。".into(),
    );
    Ok(vec![change])
}

pub fn env_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim().strip_prefix("export ").unwrap_or(line.trim());
        if line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let raw = value.trim();
        if raw.starts_with('"') {
            return serde_json::from_str::<String>(raw).ok();
        }
        // 用 strip_prefix / strip_suffix 而不是 raw[1..len - 1]：值只有一个 `'`
        // 时「开头且结尾」同时成立，下标切片成了 raw[1..0] → panic（release 档
        // `panic = "abort"`，会带走整个进程）。没闭合就落到下面按普通值处理。
        if let Some(inner) = raw
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
        {
            return Some(inner.into());
        }
        return Some(raw.split(" #").next().unwrap_or("").trim().into());
    }
    None
}

pub(super) fn merge_env(original: &str, updates: &[(&str, Option<String>)]) -> Result<String, String> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in original.lines() {
        let trimmed = line.trim();
        let assignment = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let key = assignment.split_once('=').map(|(name, _)| name.trim());
        if let Some((name, value)) = updates
            .iter()
            .find(|(name, _)| Some(*name) == key && !trimmed.starts_with('#'))
        {
            if seen.insert(*name) {
                if let Some(value) = value {
                    lines.push(format!(
                        "{}{}={}",
                        if trimmed.starts_with("export ") {
                            "export "
                        } else {
                            ""
                        },
                        name,
                        serde_json::to_string(value)
                            .map_err(|e| format!("生成环境变量失败: {e}"))?
                    ));
                }
            }
        } else {
            lines.push(line.into());
        }
    }
    for (key, value) in updates {
        if !seen.contains(key) {
            if let Some(value) = value {
                lines.push(format!(
                    "{key}={}",
                    serde_json::to_string(value).map_err(|e| format!("生成环境变量失败: {e}"))?
                ));
            }
        }
    }
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    Ok(lines.join(newline) + newline)
}

#[cfg(test)]
mod tests {
    use super::env_value;

    /// 回归：单引号没闭合时按普通值处理，不得 panic。
    ///
    /// 旧实现判完「以 `'` 开头且以 `'` 结尾」就取 `raw[1..len - 1]`：值只有
    /// 一个 `'` 时成了 `raw[1..0]` → panic。文件是本机 `~/.gemini/.env`，
    /// release 档 `panic = "abort"`，打开「Agent 配置」页就会带走整个进程。
    #[test]
    fn env_value_keeps_unclosed_single_quote_without_panicking() {
        // 没闭合：引号当普通字符保留
        assert_eq!(
            env_value("GEMINI_API_KEY='abc\n", "GEMINI_API_KEY").as_deref(),
            Some("'abc")
        );
        // 只有一个引号：旧实现在这里取 `raw[1..0]`
        assert_eq!(
            env_value("GEMINI_API_KEY='\n", "GEMINI_API_KEY").as_deref(),
            Some("'")
        );
    }

    /// 单引号闭合时取出引号里的值，不能被上面的修复误伤。
    #[test]
    fn env_value_unwraps_closed_single_quotes_without_panicking() {
        assert_eq!(
            env_value("GEMINI_API_KEY='abc'\n", "GEMINI_API_KEY").as_deref(),
            Some("abc")
        );
        assert_eq!(
            env_value("GEMINI_API_KEY=''\n", "GEMINI_API_KEY").as_deref(),
            Some("")
        );
    }

    /// 回归：Gemini CLI 开放本网关接入后，能够通过校验、应用（写入 settings.json 与 .env）、
    /// 读取实时配置，并可通过备份机制完整还原。
    #[test]
    fn gemini_cli_gateway_profile_apply_read_and_restore() {
        use super::super::super::{apply, preview, registry, validate, Profile};
        use crate::test_support;

        test_support::isolated(
            concat!(module_path!(), "::gemini_cli_gateway_profile_apply_read_and_restore"),
            || {
                let def = registry::find("gemini-cli").expect("gemini-cli def");
                assert!(def.gateway, "gemini-cli 应支持接入本网关");
                assert_eq!(def.note, "支持接入本网关或管理 Gemini API 直连配置。");

                let home = crate::paths::config_dir();
                let settings_path = home.join("settings.json");
                let env_path = home.join(".env");
                let original_settings = b"{\n  \"theme\": \"dark\"\n}\n";
                std::fs::write(&settings_path, original_settings).unwrap();

                let mut profile = Profile::new(
                    "gemini-gateway",
                    "Agent2API",
                    "gemini",
                    "http://127.0.0.1:3065",
                );
                profile.kind = "gateway".into();
                profile.auth_mode = "key".into();
                profile.api_key = "a2a-test-key".into();
                profile.model = "gemini-2.5-pro".into();

                assert!(validate::profile(def, &profile).is_ok());

                // /v1beta 尾缀应被校验拒绝（Gemini CLI 需填裸根地址）
                let mut bad_profile = profile.clone();
                bad_profile.base_url = "http://127.0.0.1:3065/v1beta".into();
                assert!(validate::profile(def, &bad_profile).is_err());

                let mut value = serde_json::from_slice::<serde_json::Value>(original_settings).unwrap();
                let mut warnings = Vec::new();
                let extra = super::write(&settings_path, &mut value, &profile, &mut warnings)
                    .expect("gemini gateway write should succeed");
                assert_eq!(value["security"]["auth"]["selectedType"], "gemini-api-key");
                assert_eq!(value["model"]["name"], "gemini-2.5-pro");
                assert_eq!(value["theme"], "dark");

                let mut main_change = super::files::Change::load(settings_path.clone()).unwrap();
                main_change.after = Some(serde_json::to_vec_pretty(&value).unwrap());
                let mut changes = vec![main_change];
                changes.extend(extra);
                let plan = super::super::Plan {
                    changes,
                    warnings,
                    profile: profile.clone(),
                    operation: "apply".into(),
                };
                let token = preview::create_restore(def.id, &plan).unwrap()["token"]
                    .as_str()
                    .unwrap()
                    .to_string();
                apply::apply_plan(def, &settings_path, &plan, &token).unwrap();

                assert!(env_path.is_file());
                let live_value: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
                let live_profiles = super::read(&settings_path, &live_value).unwrap();
                assert_eq!(live_profiles.len(), 1);
                assert_eq!(live_profiles[0].base_url, "http://127.0.0.1:3065");
                assert_eq!(live_profiles[0].api_key, "a2a-test-key");
                assert_eq!(live_profiles[0].model, "gemini-2.5-pro");

                // 还原后恢复原 settings.json 且移除新建的 .env
                let view = apply::restore_preview(def, &settings_path, false).unwrap();
                apply::restore(def, &settings_path, false, view["token"].as_str().unwrap()).unwrap();
                assert_eq!(std::fs::read(&settings_path).unwrap(), original_settings);
                assert!(!env_path.exists());
            },
        );
    }
}
