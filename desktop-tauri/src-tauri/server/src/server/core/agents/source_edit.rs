//! Agent 配置文件源文件编辑辅助：
//! 1. 对用户手动编辑的源文件内容做格式校验（JSON/JSONC/TOML/YAML/.env/DSH patch）；
//! 2. 安全还原预览阶段脱敏的 `"••••••••"` 占位符，防止误把占位符写入磁盘破坏密钥；
//! 3. 将手改后的文件内容在内存中反向解析回图形化配置字段（供「源文件 → 图形化」切换同步）；
//! 4. 检测客户端磁盘配置中现存的真实环境冲突，供详情页顶部精准提醒。

use serde_json::{json, Value};
use std::path::Path;

use super::{
    clients::{self, Plan},
    dsh_document, dsh_paths, files, preview, ClientDef, ConfigFormat, Profile,
};

const REDACTED: &str = "••••••••";

#[derive(Clone, Debug)]
pub struct SourceOverride {
    pub path: String,
    pub text: String,
}

pub fn parse_overrides(payload: &Value) -> Result<Vec<SourceOverride>, String> {
    let Some(items) = payload.get("sourceOverrides") else {
        return Ok(Vec::new());
    };
    if items.is_null() {
        return Ok(Vec::new());
    }
    let array = items
        .as_array()
        .ok_or_else(|| "sourceOverrides 必须是数组".to_string())?;
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        let path = item
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "源文件覆盖项缺少文件路径".to_string())?;
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "源文件覆盖项缺少文本内容".to_string())?;
        if text.len() as u64 > files::MAX_CONFIG_SIZE {
            return Err(format!("{path} 超过配置文件大小上限"));
        }
        out.push(SourceOverride {
            path: path.into(),
            text: text.into(),
        });
    }
    Ok(out)
}

fn format_for_path(def: &ClientDef, path: &Path) -> Option<ConfigFormat> {
    if path.file_name().is_some_and(|name| name == ".env") {
        return None;
    }
    if path.extension().is_some_and(|ext| ext == "toml") {
        return Some(ConfigFormat::Toml);
    }
    if path
        .extension()
        .is_some_and(|ext| ext == "yaml" || ext == "yml")
    {
        return Some(ConfigFormat::Yaml);
    }
    if path.extension().is_some_and(|ext| ext == "jsonc") {
        return Some(ConfigFormat::Jsonc);
    }
    if path.extension().is_some_and(|ext| ext == "json") {
        return Some(if def.format == ConfigFormat::Jsonc {
            ConfigFormat::Jsonc
        } else {
            ConfigFormat::Json
        });
    }
    Some(match def.format {
        ConfigFormat::JsonEnv => ConfigFormat::Json,
        other => other,
    })
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn restore_value_secrets(
    edited: &mut Value,
    primary: Option<&Value>,
    fallback: Option<&Value>,
    in_secret_key: bool,
) -> Result<bool, String> {
    let mut restored_any = false;
    match edited {
        Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                let is_secret = in_secret_key || preview::secret_name(key);
                let p_child = primary.and_then(|v| v.get(key));
                let f_child = fallback.and_then(|v| v.get(key));
                if is_secret && val.as_str() == Some(REDACTED) {
                    if let Some(real) = p_child
                        .or(f_child)
                        .filter(|v| v.as_str() != Some(REDACTED))
                    {
                        *val = real.clone();
                        restored_any = true;
                    } else {
                        return Err(format!(
                            "字段「{key}」仍为脱敏占位符（{REDACTED}），请填写实际值或保留原值"
                        ));
                    }
                } else if restore_value_secrets(val, p_child, f_child, is_secret)? {
                    restored_any = true;
                }
            }
        }
        Value::Array(arr) => {
            for (idx, item) in arr.iter_mut().enumerate() {
                let p_child = primary.and_then(|v| v.get(idx));
                let f_child = fallback.and_then(|v| v.get(idx));
                if in_secret_key && item.as_str() == Some(REDACTED) {
                    if let Some(real) = p_child
                        .or(f_child)
                        .filter(|v| v.as_str() != Some(REDACTED))
                    {
                        *item = real.clone();
                        restored_any = true;
                    } else {
                        return Err(format!(
                            "存在未替换的脱敏占位符（{REDACTED}），请填写实际值"
                        ));
                    }
                } else if restore_value_secrets(item, p_child, f_child, in_secret_key)? {
                    restored_any = true;
                }
            }
        }
        _ => {}
    }
    Ok(restored_any)
}

fn extract_env_map(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim_start();
        if let Some((key, val)) = body.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), val.trim().to_string());
            }
        }
    }
    map
}

fn restore_env_override(
    edited: &str,
    primary_text: &str,
    fallback_text: &str,
) -> Result<String, String> {
    if !edited.contains(REDACTED) {
        return Ok(edited.to_string());
    }
    let primary = extract_env_map(primary_text);
    let fallback = extract_env_map(fallback_text);
    let eol = if edited.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing_newline = edited.ends_with('\n');
    let mut out = Vec::new();

    for line in edited.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || !line.contains(REDACTED) {
            out.push(line.to_string());
            continue;
        }
        let Some(eq_idx) = line.find('=') else {
            out.push(line.to_string());
            continue;
        };
        let lhs = &line[..=eq_idx];
        let rhs = line[eq_idx + 1..].trim();
        let unquoted = rhs.trim_matches('"').trim_matches('\'');
        let key = lhs[..eq_idx]
            .trim()
            .strip_prefix("export ")
            .unwrap_or(lhs[..eq_idx].trim())
            .trim();
        if preview::secret_name(key) && unquoted == REDACTED {
            if let Some(real) = primary.get(key).or_else(|| fallback.get(key)) {
                out.push(format!("{lhs}{real}"));
            } else {
                return Err(format!(
                    ".env 中的「{key}」仍为脱敏占位符（{REDACTED}），请填写实际值"
                ));
            }
        } else {
            out.push(line.to_string());
        }
    }

    let mut joined = out.join(eol);
    if trailing_newline {
        joined.push_str(eol);
    }
    Ok(joined)
}

/// 将用户在「源文件」视图手动修改的内容应用到变更计划中：
/// - 仅允许覆盖本次计划涉及的可写路径（拒绝覆盖 DSH 只读继承守卫文件）；
/// - 严格按真实格式校验语法；
/// - 若包含脱敏占位符 `••••••••`，自动无损回填真实密钥值。
pub fn apply_overrides(
    def: &ClientDef,
    primary_path: &Path,
    plan: &mut Plan,
    overrides: &[SourceOverride],
) -> Result<(), String> {
    if overrides.is_empty() {
        return Ok(());
    }
    for item in overrides {
        let target_change = plan
            .changes
            .iter_mut()
            .find(|c| c.path.display().to_string() == item.path)
            .ok_or_else(|| format!("不允许直接覆盖计划外的文件：{}", item.path))?;

        if dsh_paths::is_patch(&target_change.path)
            && target_change.path.as_path() != primary_path
            && target_change.unchanged()
        {
            return Err(format!("{} 为只读继承配置文件，不能直接覆盖", item.path));
        }

        let label = file_label(&target_change.path);
        let planned_text = files::text(target_change.after.as_deref())?;
        let before_text = files::text(target_change.before.as_deref())?;

        // 如果用户没有改动脱敏后的文本（与 preview 返回完全一致），保持原计划字节不动，避免无谓重排
        if let Ok(redacted_planned) = preview::redact_for_edit(&planned_text, &target_change.path) {
            if item.text == redacted_planned {
                continue;
            }
        }

        // .env 文件处理
        if target_change
            .path
            .file_name()
            .is_some_and(|name| name == ".env")
        {
            let restored = restore_env_override(&item.text, &planned_text, &before_text)?;
            target_change.after = Some(restored.into_bytes());
            continue;
        }

        // DSH cordis.patch.yml 特殊处理
        if dsh_paths::is_patch(&target_change.path) {
            dsh_document::PatchDocument::parse(&item.text)
                .map_err(|e| format!("{label} 语法校验失败：{e}"))?;
            if item.text.contains(REDACTED) {
                return Err(format!(
                    "{label} 包含脱敏占位符（{REDACTED}），请直接填写实际值或还原为图形化内容"
                ));
            }
            target_change.after = Some(item.text.as_bytes().to_vec());
            continue;
        }

        // JSON / JSONC / TOML / YAML 统一语法校验 + 脱敏密钥无损回填
        let format = format_for_path(def, &target_change.path).unwrap_or(ConfigFormat::Json);
        let mut edited_val = files::parse(format, &item.text)
            .map_err(|e| format!("{label} 格式有误：{e}"))?;

        if item.text.contains(REDACTED) {
            let primary_val = if planned_text.trim().is_empty() {
                None
            } else {
                files::parse(format, &planned_text).ok()
            };
            let fallback_val = if before_text.trim().is_empty() {
                None
            } else {
                files::parse(format, &before_text).ok()
            };
            let restored = restore_value_secrets(
                &mut edited_val,
                primary_val.as_ref(),
                fallback_val.as_ref(),
                false,
            )?;
            if restored {
                let bytes = files::render(format, &item.text, &edited_val)
                    .map_err(|e| format!("{label} 恢复密钥后渲染失败：{e}"))?;
                target_change.after = Some(bytes);
                continue;
            }
        }

        // 不含需要还原的占位符时，100% 忠实保留用户手写的原始排版和注释
        target_change.after = Some(item.text.as_bytes().to_vec());
    }

    for change in &plan.changes {
        change.check()?;
    }
    Ok(())
}

fn extract_parsed_profile(
    def: &ClientDef,
    main_path: &Path,
    plan: &Plan,
    gateway: &str,
) -> Option<Profile> {
    if matches!(def.id, "claude-desktop" | "dsh") {
        return None;
    }
    let main_change = plan.changes.iter().find(|c| c.path == main_path)?;
    let text = files::text(main_change.after.as_deref()).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    let format = format_for_path(def, main_path).unwrap_or(def.format);
    let value = files::parse(format, &text).ok()?;
    let mut parsed_profiles = clients::read(def, main_path, &value).ok()?;
    if parsed_profiles.is_empty() {
        return None;
    }

    // 找到与当前编辑配置最匹配的条目（优先按 source_id 匹配，否则取首个）
    let wanted_source = if !plan.profile.native.source_id.is_empty() {
        plan.profile.native.source_id.clone()
    } else {
        clients::native_id(&plan.profile)
    };
    let mut matched = parsed_profiles
        .iter()
        .position(|p| !wanted_source.is_empty() && p.native.source_id == wanted_source)
        .or_else(|| {
            parsed_profiles
                .iter()
                .position(|p| !plan.profile.name.is_empty() && p.name == plan.profile.name)
        })
        .map(|idx| parsed_profiles.remove(idx))
        .unwrap_or_else(|| parsed_profiles.remove(0));

    // Gemini CLI 的 base_url 保存在同目录的 .env 中，从内存变更补充解析
    if def.id == "gemini-cli" {
        if let Some(env_change) = plan
            .changes
            .iter()
            .find(|c| c.path.file_name().is_some_and(|n| n == ".env"))
        {
            if let Ok(env_text) = files::text(env_change.after.as_deref()) {
                let env_map = extract_env_map(&env_text);
                if let Some(url) = env_map.get("GOOGLE_GEMINI_BASE_URL") {
                    matched.base_url = url.trim_matches('"').trim_matches('\'').to_string();
                }
            }
        }
    }

    // Codex 若用户同时编辑了内存中的模型目录 JSON，尝试同步模型列表
    if def.id == "codex" {
        if let Some(catalog_change) = plan
            .changes
            .iter()
            .find(|c| c.path != main_path && c.path.extension().is_some_and(|e| e == "json"))
        {
            if let Ok(cat_text) = files::text(catalog_change.after.as_deref()) {
                if let Ok(cat_val) = serde_json::from_str::<Value>(&cat_text) {
                    if let Some(models) = cat_val.get("models").and_then(Value::as_array) {
                        let mut next_models = Vec::new();
                        for entry in models {
                            let slug = entry
                                .get("slug")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            if slug.is_empty() {
                                continue;
                            }
                            let name = entry
                                .get("display_name")
                                .and_then(Value::as_str)
                                .unwrap_or(slug)
                                .to_string();
                            let existing = plan.profile.models.iter().find(|m| m.id == slug);
                            let mut model = existing.cloned().unwrap_or_default();
                            model.id = slug.into();
                            model.name = name;
                            if let Some(cw) = entry.get("context_window").and_then(Value::as_u64) {
                                model.context_window = Some(cw);
                            }
                            if let Some(lvl) = entry
                                .get("default_reasoning_level")
                                .and_then(Value::as_str)
                            {
                                model.effort = lvl.to_string();
                            }
                            next_models.push(model);
                        }
                        if !next_models.is_empty() {
                            matched.models = next_models;
                        }
                    }
                }
            }
        }
    }

    // 保留前端草稿的 id、gatewayKeyId、note 等元数据，避免切换后表单身份丢失
    matched.id = plan.profile.id.clone();
    matched.note = plan.profile.note.clone();
    matched.gateway_key_id = plan.profile.gateway_key_id.clone();
    if matched.name.trim().is_empty() {
        matched.name = plan.profile.name.clone();
    }
    matched.kind = super::kind_of(&matched.base_url, gateway).into();
    if matched.kind == "gateway" && plan.profile.auth_mode == "gateway" {
        matched.auth_mode = "gateway".into();
    }

    Some(matched)
}

/// 当用户从「源文件」切回「图形化」时，尝试从修改后的内存配置解析出更新后的表单字段。
pub fn parse_profile_from_plan(
    def: &ClientDef,
    main_path: &Path,
    plan: &Plan,
    gateway: &str,
) -> Option<Value> {
    extract_parsed_profile(def, main_path, plan, gateway).map(|p| p.view())
}

/// 在源文件直写落盘时，把解析出的主要字段同步回配置列表存储记录，防止列表显示与磁盘脱节。
pub fn sync_profile_in_place(
    def: &ClientDef,
    main_path: &Path,
    plan: &Plan,
    gateway: &str,
    target: &mut Profile,
) {
    let Some(parsed) = extract_parsed_profile(def, main_path, plan, gateway) else {
        return;
    };
    if !parsed.name.trim().is_empty() {
        target.name = parsed.name;
    }
    if !parsed.base_url.trim().is_empty() {
        target.base_url = parsed.base_url;
        target.kind = parsed.kind;
    }
    if !parsed.model.trim().is_empty() {
        target.model = parsed.model;
    }
    if !parsed.models.is_empty() {
        target.models = parsed.models;
    }
    if def.id == "claude-code" {
        target.claude_models = parsed.claude_models;
    }
    if !parsed.effort.is_empty() {
        target.effort = parsed.effort;
    }
}

/// 判断某条 warning 是否属于「必须弹窗让用户二次确认」的覆盖风险
pub fn is_blocking_warning(text: &str) -> bool {
    text.contains("覆盖该条目") || text.contains("确认后将用当前配置覆盖")
}

/// 过滤掉固定科普/免责套话，只留下真正与本次操作相关的精简提醒
pub fn is_boilerplate_warning(text: &str, client_note: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == client_note.trim() {
        return true;
    }
    [
        "模型能力来自网关目录；此客户端没有对应配置项的能力不会写入，其余字段按模型分别保存。",
        "直接修改所选客户端配置；保留其它条目、未知字段与认证，写入前自动备份。",
        "保留权限、Hooks、MCP 等设置；模型别名映射只修改填写的原生模型字段。",
        "Codex 的模型目录在启动时加载；重启后可切换全部已选模型，原有外部目录文件不会被覆盖。",
        "Claude Code 多模型菜单需要 2.1.242 或更新版本，逐模型思考设置需要 2.1.251 或更新版本；上下文和输入能力仍由客户端识别，不写入虚假的逐模型能力字段。",
        "切换或修改配置后，必须完全退出并重新启动 Claude Desktop 才会生效。",
        "写入 3P 配置会保留原有 mcpServers、偏好设置及第三方工具条目；删除当前配置可切回 Claude 官方登录。",
        "接入本网关时，非 Claude 原生模型和路由组会自动编码为桌面端认可的安全模型槽位，并保留原始展示名称。",
        "只修改所选 DSH 配置，不会同步覆盖其他运行方式。",
        "写入完成仅表示文件已校验，尚未验证 DSH 是否加载；必要时重启所选运行方式并新建会话。",
    ]
    .contains(&trimmed)
}

/// 检测客户端当前磁盘配置里真实存在的环境冲突（直接展示在详情页与编辑弹窗顶部）
pub fn detect_conflicts(def: &ClientDef, path: &Path) -> Vec<String> {
    let mut conflicts = Vec::new();
    let Ok(Some(bytes)) = files::read(path) else {
        return conflicts;
    };
    let Ok(text) = files::text(Some(&bytes)) else {
        return conflicts;
    };
    if text.trim().is_empty() {
        return conflicts;
    }
    let Ok(value) = files::parse(def.format, &text) else {
        return conflicts;
    };

    match def.id {
        "codex" => {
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
            if effective.get("model_context_window").is_some()
                || effective.get("model_auto_compact_token_limit").is_some()
            {
                conflicts.push(
                    "检测到 Codex 存在全局上下文或压缩上限设置，会覆盖逐模型配置；建议在 Codex 配置中移除后再使用多模型目录。"
                        .into(),
                );
            }
        }
        "claude-code" => {
            if value.get("availableModels").is_some() {
                conflicts.push(
                    "检测到 Claude Code 已设置模型允许名单（availableModels），可能隐藏部分所选模型；写入时会保留原有名单。"
                        .into(),
                );
            }
        }
        "kimi-code" => {
            let legacy = super::paths::kimi_legacy(path);
            if !legacy
                && (value.pointer("/thinking/effort").is_some()
                    || value
                        .pointer("/thinking/enabled")
                        .and_then(Value::as_bool)
                        == Some(false))
            {
                conflicts.push(
                    "检测到 Kimi 已有的全局思考设置会影响逐模型档位，请留意客户端设置。".into(),
                );
            }
        }
        _ => {}
    }

    conflicts
}

/// 拆分告警为「阻塞型覆盖确认提醒」与「精简操作提示」，并统一剔除固定科普废话
pub fn classify_warnings(warnings: &[String], client_note: &str) -> (Vec<String>, Vec<String>) {
    let mut confirm = Vec::new();
    let mut notices = Vec::new();
    for item in warnings {
        let trimmed = item.trim();
        if is_boilerplate_warning(trimmed, client_note) {
            continue;
        }
        if is_blocking_warning(trimmed) {
            if !confirm.iter().any(|existing: &String| existing == trimmed) {
                confirm.push(trimmed.to_string());
            }
        } else if !notices.iter().any(|existing: &String| existing == trimmed) {
            notices.push(trimmed.to_string());
        }
    }
    (confirm, notices)
}

#[allow(dead_code)]
pub fn classify_json(warnings: &[String], client_note: &str) -> Value {
    let (confirm, notices) = classify_warnings(warnings, client_note);
    json!({
        "confirmWarnings": confirm,
        "notices": notices,
    })
}
