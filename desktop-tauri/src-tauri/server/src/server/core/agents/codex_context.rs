use serde_json::{json, Value};
use std::path::Path;

use super::{apply, clients, files, paths, preview, ClientDef, Profile};

const KEY_CONTEXT_WINDOW: &str = "model_context_window";
const KEY_AUTO_COMPACT: &str = "model_auto_compact_token_limit";

fn positive_u64(value: Option<&Value>) -> Option<u64> {
    let raw = value?;
    if let Some(num) = raw.as_u64() {
        return (num > 0).then_some(num);
    }
    if let Some(num) = raw.as_i64() {
        return (num > 0).then_some(num as u64);
    }
    None
}

fn parse_optional_limit(payload: &Value, key: &str, label: &str) -> Result<Option<u64>, String> {
    let Some(value) = payload.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if let Some(num) = value.as_u64() {
        return if num > 0 {
            Ok(Some(num))
        } else {
            Err(format!("{label}必须是大于 0 的整数"))
        };
    }
    if let Some(num) = value.as_i64() {
        return if num > 0 {
            Ok(Some(num as u64))
        } else {
            Err(format!("{label}必须是大于 0 的整数"))
        };
    }
    if let Some(text) = value.as_str() {
        let trimmed = text.replace([',', '_', ' '], "");
        if trimmed.is_empty() {
            return Ok(None);
        }
        let num = trimmed
            .parse::<u64>()
            .map_err(|_| format!("{label}必须是大于 0 的整数"))?;
        return if num > 0 {
            Ok(Some(num))
        } else {
            Err(format!("{label}必须是大于 0 的整数"))
        };
    }
    Err(format!("{label}格式无效"))
}

/// 读取 Codex 当前生效的全局上下文窗口与自动压缩上限配置（合并顶层与当前 profile）。
pub fn read(def: &ClientDef, path: &Path) -> Option<Value> {
    if def.id != "codex" {
        return None;
    }
    let default_view = || {
        json!({
            "profile": "",
            "modelContextWindow": Value::Null,
            "modelAutoCompactTokenLimit": Value::Null,
            "hasContextWindow": false,
            "hasAutoCompactTokenLimit": false,
            "hasOverride": false,
        })
    };
    let Ok(Some(bytes)) = files::read(path) else {
        return Some(default_view());
    };
    let Ok(text) = files::text(Some(&bytes)) else {
        return Some(default_view());
    };
    if text.trim().is_empty() {
        return Some(default_view());
    }
    let Ok(value) = files::parse(def.format, &text) else {
        return Some(default_view());
    };
    let selected = value
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let effective = if selected.is_empty() {
        value.clone()
    } else {
        clients::merge(
            Some(&value),
            value
                .get("profiles")
                .and_then(|items| items.get(selected))
                .unwrap_or(&Value::Null),
        )
    };
    let ctx_val = effective.get(KEY_CONTEXT_WINDOW);
    let compact_val = effective.get(KEY_AUTO_COMPACT);
    let has_ctx = ctx_val.is_some();
    let has_compact = compact_val.is_some();
    Some(json!({
        "profile": selected,
        "modelContextWindow": positive_u64(ctx_val),
        "modelAutoCompactTokenLimit": positive_u64(compact_val),
        "hasContextWindow": has_ctx,
        "hasAutoCompactTokenLimit": has_compact,
        "hasOverride": has_ctx || has_compact,
    }))
}

fn build_plan(def: &ClientDef, path: &Path, payload: &Value) -> Result<clients::Plan, String> {
    if def.id != "codex" {
        return Err("仅 Codex 支持全局上下文与自动压缩配置".into());
    }
    if !def.writable || paths::detect(def).unsupported {
        return Err(def.note.into());
    }
    let context_window = parse_optional_limit(payload, "modelContextWindow", "全局上下文窗口")?;
    let auto_compact = parse_optional_limit(
        payload,
        "modelAutoCompactTokenLimit",
        "全局自动压缩上限",
    )?;
    if let (Some(window), Some(compact)) = (context_window, auto_compact) {
        if compact >= window {
            return Err("全局自动压缩上限应小于全局上下文窗口".into());
        }
    }

    let mut change = files::Change::load(path.to_path_buf())?;
    let original = files::text(change.before.as_deref())?;
    let mut value = if original.trim().is_empty() {
        json!({})
    } else {
        files::parse(def.format, &original)?
    };
    if !value.is_object() {
        return Err("Codex config.toml 必须是表".into());
    }

    let selected = value
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let apply_key = |doc: &mut Value, key: &str, desired: Option<u64>| -> Result<(), String> {
        match desired {
            Some(num) => {
                if selected.is_empty() {
                    clients::set(doc, &[key], json!(num))?;
                } else {
                    clients::set(doc, &["profiles", &selected, key], json!(num))?;
                }
            }
            None => {
                clients::remove(doc, &[key]);
                if !selected.is_empty() {
                    clients::remove(doc, &["profiles", &selected, key]);
                }
            }
        }
        Ok(())
    };

    apply_key(&mut value, KEY_CONTEXT_WINDOW, context_window)?;
    apply_key(&mut value, KEY_AUTO_COMPACT, auto_compact)?;

    change.after = Some(files::render(def.format, &original, &value)?);
    change.check()?;

    let mut warnings = Vec::new();
    if context_window.is_some() || auto_compact.is_some() {
        warnings.push("全局上下文或压缩上限会覆盖多模型目录中的逐模型配置。".into());
    }
    if !selected.is_empty() {
        warnings.push(format!("当前生效 Codex profile「{selected}」。"));
    }

    let profile = Profile::new("__codex_context__", "Codex 全局上下文设置", "responses", "");
    Ok(clients::Plan {
        changes: vec![change],
        warnings,
        profile,
        operation: "codex-context".into(),
    })
}

pub fn create_preview(def: &ClientDef, path: &Path, payload: &Value) -> Result<Value, String> {
    let plan = build_plan(def, path, payload)?;
    preview::create_restore_with(def.id, &plan, false, Some(path))
}

pub fn apply(def: &ClientDef, path: &Path, payload: &Value) -> Result<Value, String> {
    let token = payload.get("token").and_then(Value::as_str).unwrap_or("");
    if token.is_empty() {
        return Err("写入前必须生成预览并确认".into());
    }
    let plan = build_plan(def, path, payload)?;
    let changed = plan.changes.iter().any(|change| !change.unchanged());
    apply::apply_plan(def, path, &plan, token)?;
    Ok(json!({
        "clientId": def.id,
        "changed": changed,
        "verified": true,
        "needsRestart": def.needs_restart,
    }))
}
