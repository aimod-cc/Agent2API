//! Claude Desktop 3P（Third-Party）配置适配器。
//!
//! 负责读取、规划写入与删除（切回官方 1P 模式）Claude Desktop 的 4 个联动 JSON 文件：
//!   - `<normal_dir>/claude_desktop_config.json`（保留 `mcpServers`、`preferences` 等所有用户设置）
//!   - `<threep_dir>/claude_desktop_config.json`
//!   - `<threep_dir>/configLibrary/_meta.json`（保留其他工具的条目，仅维护自身条目与 `appliedId`）
//!   - `<threep_dir>/configLibrary/<profile_id>.json`（保留非地板字段，策略键仅缺省时 seed）

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;

use crate::server::core::claude_desktop_models::{
    decode_gateway_model_id, encode_gateway_model_id, is_claude_safe_model_id,
};

use super::super::{
    claude_desktop_paths::{
        is_threep_active, is_valid_profile_id, resolve_from_config_path, AGENT2API_PROFILE_ID,
        AGENT2API_PROFILE_NAME,
    },
    files::{self, Change},
    ConfigFormat, Model, Profile,
};
use super::{string, Plan};

/// Claude Desktop 3P profile 中完全由当前供应商连接接管的关键字段。
const PROFILE_FLOOR_KEYS: &[&str] = &[
    "inferenceProvider",
    "inferenceGatewayBaseUrl",
    "inferenceGatewayApiKey",
    "inferenceGatewayAuthScheme",
    "inferenceModels",
    "modelDiscoveryEnabled",
];

/// 旧版写进 `claude_desktop_config.json` 的 `enterpriseConfig` 遗留网关键，切回 1P 时清理。
const LEGACY_ENTERPRISE_GATEWAY_KEYS: &[&str] = &[
    "disableDeploymentModeChooser",
    "inferenceGatewayApiKey",
    "inferenceGatewayAuthScheme",
    "inferenceGatewayBaseUrl",
    "inferenceProvider",
];

const MAX_INFERENCE_MODELS: usize = 200;

fn parse_optional_object(bytes: Option<&[u8]>, label: &str) -> Result<(String, Value), String> {
    let original = files::text(bytes)?;
    if original.trim().is_empty() {
        return Ok((original, json!({})));
    }
    let value = files::parse(ConfigFormat::Json, &original)?;
    if !value.is_object() {
        return Err(format!("{label} 必须是 JSON 对象"));
    }
    Ok((original, value))
}

fn read_optional_object(path: &Path, label: &str) -> Result<Option<Value>, String> {
    let Some(bytes) = files::read(path)? else {
        return Ok(None);
    };
    let text = files::text(Some(&bytes))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = files::parse(ConfigFormat::Json, &text)?;
    if !value.is_object() {
        return Err(format!("{label} 必须是 JSON 对象"));
    }
    Ok(Some(value))
}

fn read_deployment_mode(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(|doc| doc.get("deploymentMode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
}

fn parse_inference_models(profile_doc: &Value) -> Vec<Model> {
    let Some(items) = profile_doc.get("inferenceModels").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let (raw_name, label_override, supports_1m) = match item {
            Value::String(name) => (name.trim(), None, false),
            Value::Object(obj) => (
                obj.get("name").and_then(Value::as_str).map(str::trim).unwrap_or(""),
                obj.get("labelOverride")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                obj.get("supports1m").and_then(Value::as_bool).unwrap_or(false),
            ),
            _ => continue,
        };
        if raw_name.is_empty() {
            continue;
        }
        let id = decode_gateway_model_id(raw_name).unwrap_or_else(|| raw_name.to_string());
        if !seen.insert(id.clone()) {
            continue;
        }
        let name = label_override
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        models.push(Model {
            id,
            name,
            context_window: supports_1m.then_some(1_000_000),
            ..Default::default()
        });
    }
    models
}

/// 读取当前生效的 Claude Desktop 3P 网关配置。
/// 处于官方 1P 模式或未配置任何 3P 网关 profile 时返回空列表。
pub fn read(path: &Path) -> Result<Vec<Profile>, String> {
    let paths = resolve_from_config_path(path);
    let normal = read_optional_object(&paths.normal_config_path, "Claude Desktop 主配置文件")?;
    let threep = read_optional_object(&paths.threep_config_path, "Claude Desktop 3P 配置文件")?;

    let normal_mode = read_deployment_mode(normal.as_ref());
    let threep_mode = read_deployment_mode(threep.as_ref());
    if !is_threep_active(path, normal_mode, threep_mode) {
        return Ok(Vec::new());
    }

    let Some(meta) = read_optional_object(&paths.meta_path, "Claude Desktop configLibrary/_meta.json")?
    else {
        return Ok(Vec::new());
    };
    let applied_id = string(&meta, "appliedId").trim().to_string();
    if applied_id.is_empty() || !is_valid_profile_id(&applied_id) {
        return Ok(Vec::new());
    }
    let profile_path = paths.profile_path(&applied_id);
    let Some(profile_doc) = read_optional_object(&profile_path, "Claude Desktop 3P profile 文件")?
    else {
        return Ok(Vec::new());
    };

    if string(&profile_doc, "inferenceProvider") != "gateway" {
        return Ok(Vec::new());
    }
    let base_url = string(&profile_doc, "inferenceGatewayBaseUrl")
        .trim()
        .trim_end_matches('/')
        .to_string();
    if base_url.is_empty() {
        return Ok(Vec::new());
    }

    let entry_name = meta
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries.iter().find_map(|entry| {
                (entry.get("id").and_then(Value::as_str) == Some(applied_id.as_str()))
                    .then(|| {
                        entry
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                    })
                    .flatten()
            })
        })
        .unwrap_or("Claude Desktop 当前配置");

    let profile_id = if applied_id == AGENT2API_PROFILE_ID {
        "claude-desktop-current".to_string()
    } else {
        format!("claude-desktop-{applied_id}")
    };
    let mut profile = Profile::new(&profile_id, entry_name, "anthropic", &base_url);
    profile.api_key = string(&profile_doc, "inferenceGatewayApiKey");
    profile.models = parse_inference_models(&profile_doc);
    profile.model = profile
        .models
        .first()
        .map(|model| model.id.clone())
        .unwrap_or_default();
    profile.native.source_id = applied_id.clone();
    profile.native.entry = profile_doc.clone();
    profile.native.settings = json!({
        "appliedId": applied_id,
        "authScheme": string(&profile_doc, "inferenceGatewayAuthScheme"),
    });
    Ok(vec![profile])
}

fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

fn resolve_target_profile_id(profile: &Profile) -> String {
    let source = profile.native.source_id.trim();
    if is_uuid(source) {
        source.to_string()
    } else {
        AGENT2API_PROFILE_ID.to_string()
    }
}

fn build_inference_models(profile: &Profile) -> Result<Option<Value>, String> {
    if profile.models.is_empty() {
        return Ok(None);
    }

    // Claude Desktop 始终以 `inferenceModels` 第一项作为默认模型，先将默认模型置顶。
    let mut ordered: Vec<&Model> = Vec::with_capacity(profile.models.len());
    if !profile.model.is_empty() {
        if let Some(default_item) = profile.models.iter().find(|m| m.id == profile.model) {
            ordered.push(default_item);
        }
    }
    for model in &profile.models {
        if !ordered.iter().any(|existing| existing.id == model.id) {
            ordered.push(model);
        }
    }

    let mut entries = Vec::with_capacity(ordered.len().min(MAX_INFERENCE_MODELS));
    let mut seen_wire = HashSet::new();
    for model in ordered.into_iter().take(MAX_INFERENCE_MODELS) {
        let raw_id = model.id.trim();
        if raw_id.is_empty() {
            continue;
        }
        let wire_name = if profile.kind == "gateway" {
            encode_gateway_model_id(raw_id)
        } else {
            if !is_claude_safe_model_id(raw_id) {
                return Err(format!(
                    "直连模式下 Claude Desktop 只接受 claude-sonnet-* / claude-opus-* / claude-haiku-* / claude-fable-* 模型名，无法写入「{raw_id}」；如需使用其他模型，请切换为「本网关」模式"
                ));
            }
            raw_id.to_string()
        };
        if wire_name.is_empty() || !seen_wire.insert(wire_name.to_ascii_lowercase()) {
            continue;
        }
        let display_name = model.name.trim();
        let label = if !display_name.is_empty() && display_name != wire_name {
            Some(display_name)
        } else if wire_name != raw_id {
            Some(raw_id)
        } else {
            None
        };
        let supports_1m = model.context_window.is_some_and(|window| window >= 1_000_000);
        let item = if label.is_some() || supports_1m {
            let mut obj = Map::new();
            obj.insert("name".into(), json!(wire_name));
            if let Some(label) = label {
                obj.insert("labelOverride".into(), json!(label));
            }
            if supports_1m {
                obj.insert("supports1m".into(), json!(true));
                obj.insert("prefer1m".into(), json!(true));
            }
            Value::Object(obj)
        } else {
            Value::String(wire_name)
        };
        entries.push(item);
    }

    Ok((!entries.is_empty()).then_some(Value::Array(entries)))
}

fn render_deployment_change(path: std::path::PathBuf, mode: &str, clean_legacy: bool) -> Result<Change, String> {
    let mut change = Change::load(path)?;
    let (original, mut doc) = parse_optional_object(change.before.as_deref(), "Claude Desktop 配置文件")?;
    let obj = doc
        .as_object_mut()
        .ok_or_else(|| "Claude Desktop 配置文件必须是 JSON 对象".to_string())?;
    obj.insert("deploymentMode".into(), json!(mode));
    if clean_legacy {
        if let Some(enterprise) = obj.get_mut("enterpriseConfig").and_then(Value::as_object_mut) {
            for key in LEGACY_ENTERPRISE_GATEWAY_KEYS {
                enterprise.remove(*key);
            }
            if enterprise.is_empty() {
                obj.remove("enterpriseConfig");
            }
        }
    }
    change.after = Some(files::render(ConfigFormat::Json, &original, &doc)?);
    Ok(change)
}

/// 生成启用 / 更新 Claude Desktop 3P 网关配置的 4 文件原子变更计划。
pub fn plan(path: &Path, profile: &Profile, operation: &str) -> Result<Plan, String> {
    let paths = resolve_from_config_path(path);
    let target_id = resolve_target_profile_id(profile);
    let profile_path = paths.profile_path(&target_id);

    // 1 & 2. 两个主配置文件写入 deploymentMode = "3p"，保留 mcpServers / preferences 等一切原有字段
    let normal_change = render_deployment_change(paths.normal_config_path.clone(), "3p", false)?;
    let threep_change = render_deployment_change(paths.threep_config_path.clone(), "3p", false)?;

    // 3. 写入 configLibrary/<target_id>.json
    let mut profile_change = Change::load(profile_path)?;
    let (profile_original, mut profile_doc) =
        parse_optional_object(profile_change.before.as_deref(), "Claude Desktop 3P profile 文件")?;
    let existing_api_key = string(&profile_doc, "inferenceGatewayApiKey");
    let existing_auth_scheme = string(&profile_doc, "inferenceGatewayAuthScheme");

    let profile_obj = profile_doc
        .as_object_mut()
        .ok_or_else(|| "Claude Desktop 3P profile 必须是 JSON 对象".to_string())?;

    // 清掉旧连接地板字段，保留用户在桌面端自设的其它非连接偏好
    for key in PROFILE_FLOOR_KEYS {
        profile_obj.remove(*key);
    }
    // 策略键仅在原文件缺失时写入，用户若主动收紧过白名单或选择器开关则原样保留
    profile_obj
        .entry("coworkEgressAllowedHosts".to_string())
        .or_insert_with(|| json!(["*"]));
    profile_obj
        .entry("disableDeploymentModeChooser".to_string())
        .or_insert_with(|| json!(true));

    profile_obj.insert("inferenceProvider".into(), json!("gateway"));
    profile_obj.insert(
        "inferenceGatewayBaseUrl".into(),
        json!(profile.base_url.trim().trim_end_matches('/')),
    );

    let auth_scheme = if profile.kind == "gateway" {
        "bearer".to_string()
    } else if !existing_auth_scheme.is_empty() {
        existing_auth_scheme
    } else {
        let saved_scheme = profile
            .native
            .settings
            .get("authScheme")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if saved_scheme.is_empty() {
            "bearer".to_string()
        } else {
            saved_scheme.to_string()
        }
    };
    profile_obj.insert("inferenceGatewayAuthScheme".into(), json!(auth_scheme));

    let resolved_key = if profile.auth_mode == "preserve" {
        let from_native = profile
            .native
            .entry
            .get("inferenceGatewayApiKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !profile.api_key.is_empty() {
            Some(profile.api_key.clone())
        } else if !existing_api_key.is_empty() {
            Some(existing_api_key)
        } else if !from_native.is_empty() {
            Some(from_native.to_string())
        } else {
            return Err("新配置没有可保留的认证，请选择网关 Key、API Key 或无需认证".into());
        }
    } else {
        super::super::validate::credential(profile)?
    };
    if let Some(key) = resolved_key.filter(|key| !key.is_empty()) {
        profile_obj.insert("inferenceGatewayApiKey".into(), json!(key));
    }

    if let Some(models_val) = build_inference_models(profile)? {
        profile_obj.insert("inferenceModels".into(), models_val);
    }
    if profile.kind == "gateway" {
        // 显式开启发现，让桌面端从 `/claude-desktop/v1/models` 补齐模型来源说明
        profile_obj.insert("modelDiscoveryEnabled".into(), json!(true));
    }

    profile_change.after = Some(files::render(
        ConfigFormat::Json,
        &profile_original,
        &profile_doc,
    )?);

    // 4. 更新 configLibrary/_meta.json：原位更新或追加自身条目，保留其他工具（如 CC Switch）条目
    let mut meta_change = Change::load(paths.meta_path.clone())?;
    let (meta_original, mut meta_doc) =
        parse_optional_object(meta_change.before.as_deref(), "Claude Desktop configLibrary/_meta.json")?;
    let meta_obj = meta_doc
        .as_object_mut()
        .ok_or_else(|| "Claude Desktop configLibrary/_meta.json 必须是 JSON 对象".to_string())?;
    let entry_name = if profile.name.trim().is_empty() {
        AGENT2API_PROFILE_NAME
    } else {
        profile.name.trim()
    };
    let entries = meta_obj
        .entry("entries".to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "configLibrary/_meta.json 中的 entries 必须是数组".to_string())?;
    if let Some(existing) = entries
        .iter_mut()
        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(target_id.as_str()))
    {
        if let Some(obj) = existing.as_object_mut() {
            obj.insert("name".into(), json!(entry_name));
        } else {
            *existing = json!({ "id": target_id, "name": entry_name });
        }
    } else {
        entries.push(json!({ "id": target_id, "name": entry_name }));
    }
    meta_obj.insert("appliedId".into(), json!(target_id));
    meta_change.after = Some(files::render(
        ConfigFormat::Json,
        &meta_original,
        &meta_doc,
    )?);

    let changes = vec![normal_change, threep_change, profile_change, meta_change];
    for change in &changes {
        change.check()?;
    }

    let mut warnings = vec![
        "切换或修改配置后，必须完全退出并重新启动 Claude Desktop 才会生效。".into(),
        "写入 3P 配置会保留原有 mcpServers、偏好设置及第三方工具条目；删除当前配置可切回 Claude 官方登录。".into(),
    ];
    if profile.kind == "gateway" {
        warnings.push(
            "接入本网关时，非 Claude 原生模型和路由组会自动编码为桌面端认可的安全模型槽位，并保留原始展示名称。".into(),
        );
    }

    let mut planned_profile = profile.clone();
    planned_profile.native.source_id = target_id;
    Ok(Plan {
        changes,
        warnings,
        profile: planned_profile,
        operation: operation.into(),
    })
}

/// 删除当前生效的 Claude Desktop 3P 配置并切回官方 1P 登录模式。
pub fn delete_plan(path: &Path, profile: &Profile) -> Result<Plan, String> {
    let paths = resolve_from_config_path(path);
    let target_id = resolve_target_profile_id(profile);

    let mut changes = Vec::new();
    changes.push(render_deployment_change(
        paths.normal_config_path.clone(),
        "1p",
        false,
    )?);
    if paths.threep_config_path.exists() {
        changes.push(render_deployment_change(
            paths.threep_config_path.clone(),
            "1p",
            true,
        )?);
    }

    if paths.meta_path.exists() {
        let mut meta_change = Change::load(paths.meta_path.clone())?;
        let (meta_original, mut meta_doc) = parse_optional_object(
            meta_change.before.as_deref(),
            "Claude Desktop configLibrary/_meta.json",
        )?;
        let meta_obj = meta_doc
            .as_object_mut()
            .ok_or_else(|| "configLibrary/_meta.json 必须是 JSON 对象".to_string())?;
        if let Some(entries) = meta_obj.get_mut("entries").and_then(Value::as_array_mut) {
            entries.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(target_id.as_str()));
        }
        if meta_obj.get("appliedId").and_then(Value::as_str) == Some(target_id.as_str()) {
            meta_obj.remove("appliedId");
        }
        meta_change.after = Some(files::render(
            ConfigFormat::Json,
            &meta_original,
            &meta_doc,
        )?);
        changes.push(meta_change);
    }

    let profile_path = paths.profile_path(&target_id);
    if profile_path.exists() {
        let mut profile_change = Change::load(profile_path)?;
        let (profile_original, mut profile_doc) = parse_optional_object(
            profile_change.before.as_deref(),
            "Claude Desktop 3P profile 文件",
        )?;
        if let Some(obj) = profile_doc.as_object_mut() {
            for key in PROFILE_FLOOR_KEYS {
                obj.remove(*key);
            }
        }
        profile_change.after = Some(files::render(
            ConfigFormat::Json,
            &profile_original,
            &profile_doc,
        )?);
        changes.push(profile_change);
    }

    for change in &changes {
        change.check()?;
    }
    let mut target = profile.clone();
    target.kind = "native-delete".into();
    Ok(Plan {
        changes,
        profile: target,
        operation: "native-delete".into(),
        warnings: vec![
            "将把 Claude Desktop 切回官方登录模式（1p），并清除磁盘上的第三方接口密钥；保留原有 mcpServers 与其它设置。".into(),
            "请完全退出并重新启动 Claude Desktop 使其回到官方登录。".into(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::agents::claude_desktop_paths::CONFIG_FILE;

    fn apply_changes(plan: &Plan) {
        for change in &plan.changes {
            if let Some(after) = &change.after {
                if let Some(parent) = change.path.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(&change.path, after).unwrap();
            }
        }
    }

    #[test]
    fn gateway_plan_encodes_non_claude_models_preserves_mcp_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let normal_cfg = dir.path().join("Claude").join(CONFIG_FILE);
        std::fs::create_dir_all(normal_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &normal_cfg,
            serde_json::to_vec_pretty(&json!({
                "mcpServers": { "fs": { "command": "npx" } },
                "preferences": { "sidebarMode": "chat" }
            }))
            .unwrap(),
        )
        .unwrap();

        let paths = resolve_from_config_path(&normal_cfg);
        std::fs::create_dir_all(&paths.config_library_path).unwrap();
        std::fs::write(
            &paths.meta_path,
            serde_json::to_vec_pretty(&json!({
                "appliedId": "00000000-0000-4000-8000-000000157210",
                "entries": [{ "id": "00000000-0000-4000-8000-000000157210", "name": "CC Switch" }]
            }))
            .unwrap(),
        )
        .unwrap();

        let mut profile = Profile::new(
            "p-cd-1",
            "Agent2API",
            "anthropic",
            "http://127.0.0.1:3065/claude-desktop",
        );
        profile.kind = "gateway".into();
        profile.auth_mode = "key".into();
        profile.api_key = "sk-a2a-test".into();
        profile.model = "deepseek-v4".into();
        profile.models = vec![
            Model {
                id: "claude-sonnet-4-6".into(),
                name: "Claude Sonnet 4.6".into(),
                context_window: Some(1_000_000),
                ..Default::default()
            },
            Model {
                id: "deepseek-v4".into(),
                name: "DeepSeek V4".into(),
                context_window: Some(128_000),
                ..Default::default()
            },
            Model {
                id: "coding-pool".into(),
                name: "主力写代码".into(),
                context_window: Some(1_000_000),
                ..Default::default()
            },
        ];

        let planned = plan(&normal_cfg, &profile, "default").unwrap();
        apply_changes(&planned);

        // 1. 保留 mcpServers 和 preferences，deploymentMode 改为 3p
        let normal_val: Value = serde_json::from_slice(&std::fs::read(&normal_cfg).unwrap()).unwrap();
        assert_eq!(normal_val["deploymentMode"], json!("3p"));
        assert_eq!(normal_val["mcpServers"]["fs"]["command"], json!("npx"));
        assert_eq!(normal_val["preferences"]["sidebarMode"], json!("chat"));

        // 2. _meta.json 保留 CC Switch 条目，并新增且激活 Agent2API
        let meta_val: Value = serde_json::from_slice(&std::fs::read(&paths.meta_path).unwrap()).unwrap();
        assert_eq!(meta_val["appliedId"], json!(AGENT2API_PROFILE_ID));
        assert_eq!(meta_val["entries"].as_array().unwrap().len(), 2);

        // 3. profile JSON 全部使用安全模型名，默认模型置顶，1M 写 supports1m + prefer1m
        let prof_val: Value =
            serde_json::from_slice(&std::fs::read(paths.profile_path(AGENT2API_PROFILE_ID)).unwrap())
                .unwrap();
        assert_eq!(prof_val["inferenceProvider"], json!("gateway"));
        assert_eq!(prof_val["inferenceGatewayAuthScheme"], json!("bearer"));
        assert_eq!(prof_val["modelDiscoveryEnabled"], json!(true));
        let models = prof_val["inferenceModels"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        // 默认模型 deepseek-v4 排首位，且已编码
        let first_name = models[0]["name"].as_str().unwrap();
        assert!(is_claude_safe_model_id(first_name));
        assert_eq!(decode_gateway_model_id(first_name).as_deref(), Some("deepseek-v4"));
        assert_eq!(models[0]["labelOverride"], json!("DeepSeek V4"));
        // 原生安全模型 claude-sonnet-4-6 原样保留 + 1M 标记
        assert_eq!(models[1]["name"], json!("claude-sonnet-4-6"));
        assert_eq!(models[1]["supports1m"], json!(true));
        assert_eq!(models[1]["prefer1m"], json!(true));
        // 路由组也安全编码 + 1M 标记
        let third_name = models[2]["name"].as_str().unwrap();
        assert!(is_claude_safe_model_id(third_name));
        assert_eq!(decode_gateway_model_id(third_name).as_deref(), Some("coding-pool"));
        assert_eq!(models[2]["labelOverride"], json!("主力写代码"));
        assert_eq!(models[2]["supports1m"], json!(true));

        // 4. 读回后自动还原真实模型 ID，且默认模型一致
        let live = read(&normal_cfg).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].base_url, "http://127.0.0.1:3065/claude-desktop");
        assert_eq!(live[0].api_key, "sk-a2a-test");
        assert_eq!(live[0].model, "deepseek-v4");
        assert_eq!(live[0].models.len(), 3);
        assert_eq!(live[0].models[0].id, "deepseek-v4");
        assert_eq!(live[0].models[1].id, "claude-sonnet-4-6");
        assert_eq!(live[0].models[1].context_window, Some(1_000_000));
        assert_eq!(live[0].models[2].id, "coding-pool");

        // 5. 删除配置后切回官方 1p 模式、清除磁盘密钥、保留 mcpServers 与其他工具条目
        let deleted = delete_plan(&normal_cfg, &live[0]).unwrap();
        apply_changes(&deleted);
        let normal_after: Value = serde_json::from_slice(&std::fs::read(&normal_cfg).unwrap()).unwrap();
        assert_eq!(normal_after["deploymentMode"], json!("1p"));
        assert_eq!(normal_after["mcpServers"]["fs"]["command"], json!("npx"));
        let prof_after: Value =
            serde_json::from_slice(&std::fs::read(paths.profile_path(AGENT2API_PROFILE_ID)).unwrap())
                .unwrap();
        assert!(prof_after.get("inferenceGatewayApiKey").is_none());
        assert!(prof_after.get("inferenceProvider").is_none());
        assert_eq!(prof_after["coworkEgressAllowedHosts"], json!(["*"]));
        let meta_after: Value = serde_json::from_slice(&std::fs::read(&paths.meta_path).unwrap()).unwrap();
        assert!(meta_after.get("appliedId").is_none());
        assert_eq!(meta_after["entries"].as_array().unwrap().len(), 1);
        assert!(read(&normal_cfg).unwrap().is_empty());
    }

    #[test]
    fn direct_mode_allows_empty_models_and_rejects_unsafe_model_ids() {
        let dir = tempfile::tempdir().unwrap();
        let normal_cfg = dir.path().join("Claude").join(CONFIG_FILE);

        let mut direct = Profile::new("p-direct", "Custom", "anthropic", "https://api.example.com");
        direct.kind = "relay".into();
        direct.auth_mode = "key".into();
        direct.api_key = "sk-direct".into();

        // 直连空列表合法，不写 inferenceModels 与 modelDiscoveryEnabled
        let planned = plan(&normal_cfg, &direct, "default").unwrap();
        apply_changes(&planned);
        let paths = resolve_from_config_path(&normal_cfg);
        let prof_val: Value =
            serde_json::from_slice(&std::fs::read(paths.profile_path(AGENT2API_PROFILE_ID)).unwrap())
                .unwrap();
        assert!(prof_val.get("inferenceModels").is_none());
        assert!(prof_val.get("modelDiscoveryEnabled").is_none());

        // 直连非安全模型名必须拒绝
        direct.model = "deepseek-v4".into();
        direct.models = vec![Model {
            id: "deepseek-v4".into(),
            name: "DeepSeek V4".into(),
            ..Default::default()
        }];
        let err = plan(&normal_cfg, &direct, "default").err().expect("must reject");
        assert!(err.contains("直连模式"));
    }

    #[test]
    fn reads_3p_profile_when_normal_is_1p_and_threep_is_3p_or_path_overridden() {
        let dir = tempfile::tempdir().unwrap();
        let normal_cfg = dir.path().join("Claude").join(CONFIG_FILE);
        let paths = resolve_from_config_path(&normal_cfg);
        std::fs::create_dir_all(normal_cfg.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&paths.config_library_path).unwrap();

        let profile_id = "e4b009d1-85ed-4fec-840d-ac88de326754";
        std::fs::write(
            &paths.normal_config_path,
            serde_json::to_vec_pretty(&json!({
                "deploymentMode": "1p",
                "mcpServers": { "rea": { "command": "node" } }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            &paths.threep_config_path,
            serde_json::to_vec_pretty(&json!({
                "deploymentMode": "3p",
                "mcpServers": {}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            &paths.meta_path,
            serde_json::to_vec_pretty(&json!({
                "appliedId": profile_id,
                "entries": [{
                    "id": profile_id,
                    "name": "a2a gateway",
                    "provider": "gateway"
                }],
                "isManaged": false
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            paths.profile_path(profile_id),
            serde_json::to_vec_pretty(&json!({
                "inferenceProvider": "gateway",
                "inferenceGatewayBaseUrl": "http://127.0.0.1:3065",
                "inferenceGatewayApiKey": "__sealed__:opaque-secret",
                "inferenceModels": [
                    "claude-sonnet-4-6",
                    "claude-sonnet-5",
                    "claude-opus-5",
                    "claude-haiku-5-5"
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        // 1P 主配置仍为 "1p"、但 3P 配置声明 "3p" 时，按默认入口也能读出 3P 网关配置
        let live = read(&normal_cfg).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].name, "a2a gateway");
        assert_eq!(live[0].base_url, "http://127.0.0.1:3065");
        assert_eq!(live[0].api_key, "__sealed__:opaque-secret");
        assert_eq!(live[0].native.source_id, profile_id);
        assert_eq!(live[0].model, "claude-sonnet-4-6");
        assert_eq!(live[0].models.len(), 4);

        // 两边都切回 "1p" 时，默认入口不误报残留 3P 配置
        std::fs::write(&paths.threep_config_path, r#"{"deploymentMode":"1p"}"#).unwrap();
        assert!(read(&normal_cfg).unwrap().is_empty());

        // 用户显式覆盖路径指向 Claude-3p 或 configLibrary/_meta.json 时仍可直接读取
        let from_threep = read(&paths.threep_config_path).unwrap();
        assert_eq!(from_threep.len(), 1);
        assert_eq!(from_threep[0].name, "a2a gateway");
        let from_meta = read(&paths.meta_path).unwrap();
        assert_eq!(from_meta.len(), 1);
        assert_eq!(from_meta[0].name, "a2a gateway");
    }
}
