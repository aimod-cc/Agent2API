//! 用户自定义 Agent Skill：ZIP 压缩包与单文件 SKILL.md 的校验、解析、存储与更新。
//!
//! ── 存储布局 ────────────────────────────────────────────────
//!   · 元数据：`kv.toolServices.customSkills`（随配置持久化与云同步）；
//!   · 包文件：`{config_dir}/custom-skills/<slug>/...`（独立落盘，避免大文件撑爆配置 JSON）。
//!
//! ── 安全边界 ────────────────────────────────────────────────
//!   · ZIP 限制：压缩体积 ≤ 10 MiB、解压总大小 ≤ 25 MiB、文件数 ≤ 200；
//!   · 严格拦截 Zip Slip（`..`、绝对路径、盘符、控制字符）与符号链接条目；
//!   · 忽略系统垃圾文件（`__MACOSX/`、`.DS_Store`、`Thumbs.db`）；
//!   · 单层顶层目录（如 `my-skill/SKILL.md`）自动剥离并用于建议目录标识。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::custom_skill_archive::{extract_package, prepend_frontmatter};
use crate::server::core::agents;

pub const CUSTOM_SKILL_ID_PREFIX: &str = "cskill-";
pub const MAX_CUSTOM_SKILLS: usize = 100;
pub const MAX_ZIP_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_SKILL_MD_BYTES: usize = 1024 * 1024;
pub const MAX_FILES_PER_SKILL: usize = 200;
pub const MANAGED_MARKER_FILE: &str = ".agent2api-skill.json";

pub(super) const RESERVED_SLUGS: [&str; 2] = [super::WEB_SEARCH_PACKAGE, super::PLUGIN_BUILDER_SKILL_NAME];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomSkillRecord {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub files: Vec<String>,
    pub total_bytes: u64,
    pub source_kind: String,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackageSourceInput {
    pub format: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub content_text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UploadSkillInput {
    pub slug: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub format: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub content_text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateSkillInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub skill_md: Option<String>,
    #[serde(default)]
    pub replace_package: Option<PackageSourceInput>,
}

pub fn is_custom_skill_id(id: &str) -> bool {
    id.starts_with(CUSTOM_SKILL_ID_PREFIX) && id.len() > CUSTOM_SKILL_ID_PREFIX.len()
}

pub fn normalize_list(items: &mut Vec<CustomSkillRecord>) {
    let mut seen = BTreeSet::new();
    items.retain_mut(|item| {
        item.slug = item.slug.trim().to_string();
        if validate_slug(&item.slug).is_err() {
            return false;
        }
        item.id = format!("{CUSTOM_SKILL_ID_PREFIX}{}", item.slug);
        if item.name.trim().is_empty() {
            item.name = item.slug.clone();
        }
        if item.version.trim().is_empty() {
            item.version = "1.0.0".into();
        }
        if !matches!(item.source_kind.as_str(), "zip" | "markdown") {
            item.source_kind = "zip".into();
        }
        seen.insert(item.slug.to_ascii_lowercase())
    });
}

pub fn find(id: &str) -> Option<CustomSkillRecord> {
    if !is_custom_skill_id(id) {
        return None;
    }
    super::load().custom_skills.into_iter().find(|item| item.id == id)
}

pub fn list() -> Vec<CustomSkillRecord> {
    super::load().custom_skills
}

pub fn skills_root_dir() -> PathBuf {
    crate::paths::config_dir().join("custom-skills")
}

pub fn skill_dir(slug: &str) -> PathBuf {
    skills_root_dir().join(slug)
}

pub fn package_exists(slug: &str) -> bool {
    skill_dir(slug).join("SKILL.md").is_file()
}

fn validate_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty() || slug.len() > 64 {
        return Err("目录标识长度需为 1～64 个字符".into());
    }
    if slug.starts_with('.') {
        return Err("目录标识不能以点号开头".into());
    }
    if !slug
        .bytes()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
    {
        return Err("目录标识只能包含英文字母、数字、连字符（-）和下划线（_）".into());
    }
    if RESERVED_SLUGS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(slug))
    {
        return Err(format!("目录标识 {slug} 与内置 Skill 冲突，请换一个名称"));
    }
    Ok(())
}

pub fn inspect(source: &PackageSourceInput) -> Result<Value, String> {
    let extracted = extract_package(source)?;
    let files: Vec<String> = extracted.files.keys().cloned().collect();
    let preview: String = extracted.skill_md.chars().take(4000).collect();
    Ok(json!({
        "format": extracted.format,
        "suggested_slug": extracted.suggested_slug,
        "name": extracted.name,
        "description": extracted.description,
        "version": extracted.version,
        "files": files,
        "total_bytes": extracted.total_bytes,
        "has_frontmatter": extracted.has_frontmatter,
        "skill_md_preview": preview,
    }))
}

fn write_package_dir(slug: &str, files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let root = skills_root_dir();
    std::fs::create_dir_all(&root).map_err(|error| format!("创建自定义 Skill 存储目录失败：{error}"))?;
    let target = root.join(slug);
    let stamp = crate::server::logging::now_ms();
    let staging = root.join(format!(".staging-{slug}-{stamp}"));
    let backup = root.join(format!(".backup-{slug}-{stamp}"));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|error| format!("创建临时目录失败：{error}"))?;

    for (relative, bytes) in files {
        let dest = staging.join(relative);
        if let Some(parent) = dest.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(format!("创建子目录失败：{error}"));
            }
        }
        if let Err(error) = std::fs::write(&dest, bytes) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("写入 Skill 文件失败：{error}"));
        }
    }

    let had_existing = target.exists();
    if had_existing {
        if let Err(error) = std::fs::rename(&target, &backup) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("替换旧 Skill 包失败：{error}"));
        }
    }
    if let Err(error) = std::fs::rename(&staging, &target) {
        let _ = std::fs::remove_dir_all(&staging);
        if had_existing && backup.exists() {
            let _ = std::fs::rename(&backup, &target);
        }
        return Err(format!("保存 Skill 包失败：{error}"));
    }
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

pub fn create(input: UploadSkillInput) -> Result<CustomSkillRecord, String> {
    let slug = input.slug.trim().to_string();
    validate_slug(&slug)?;
    let source = PackageSourceInput {
        format: input.format,
        filename: input.filename,
        content_base64: input.content_base64,
        content_text: input.content_text,
    };
    let mut extracted = extract_package(&source)?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or(extracted.name);
    if name.chars().count() > 120 {
        return Err("显示名称不能超过 120 个字符".into());
    }
    let description = input
        .description
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or(extracted.description);
    if description.chars().count() > 500 {
        return Err("简介不能超过 500 个字符".into());
    }
    let version = input
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or(extracted.version);
    if version.chars().count() > 32 {
        return Err("版本号不能超过 32 个字符".into());
    }

    // 单个 markdown 缺少 frontmatter 时自动补齐，确保各客户端可正确识别
    if extracted.format == "markdown" && !extracted.has_frontmatter {
        let wrapped = prepend_frontmatter(&slug, &description, &version, &extracted.skill_md);
        let bytes = wrapped.into_bytes();
        extracted.total_bytes = bytes.len() as u64;
        extracted.files.insert("SKILL.md".into(), bytes);
    }

    // 先检查配额与重名再落盘
    let current = super::load();
    if current.custom_skills.len() >= MAX_CUSTOM_SKILLS {
        return Err(format!("最多支持上传 {MAX_CUSTOM_SKILLS} 个自定义 Skill"));
    }
    if current
        .custom_skills
        .iter()
        .any(|item| item.slug.eq_ignore_ascii_case(&slug))
    {
        return Err(format!("已存在同名自定义 Skill：{slug}"));
    }

    write_package_dir(&slug, &extracted.files)?;

    let now = crate::server::logging::now_ms();
    let record = CustomSkillRecord {
        id: format!("{CUSTOM_SKILL_ID_PREFIX}{slug}"),
        slug: slug.clone(),
        name,
        description,
        version,
        files: extracted.files.keys().cloned().collect(),
        total_bytes: extracted.total_bytes,
        source_kind: extracted.format,
        enabled: true,
        created_at: now,
        updated_at: now,
    };

    if let Err(error) = super::try_update(|config| {
        if config.custom_skills.len() >= MAX_CUSTOM_SKILLS {
            return Err(format!("最多支持上传 {MAX_CUSTOM_SKILLS} 个自定义 Skill"));
        }
        if config
            .custom_skills
            .iter()
            .any(|item| item.slug.eq_ignore_ascii_case(&slug))
        {
            return Err(format!("已存在同名自定义 Skill：{slug}"));
        }
        config.custom_skills.push(record.clone());
        Ok(())
    }) {
        let _ = std::fs::remove_dir_all(skill_dir(&slug));
        return Err(error);
    }

    Ok(record)
}

pub fn update_item(id: &str, input: UpdateSkillInput) -> Result<CustomSkillRecord, String> {
    let existing = find(id).ok_or_else(|| "未找到该自定义 Skill".to_string())?;
    let mut next_files = existing.files.clone();
    let mut next_total_bytes = existing.total_bytes;
    let mut next_source_kind = existing.source_kind.clone();
    let mut next_name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| existing.name.clone());
    let mut next_description = input
        .description
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or_else(|| existing.description.clone());
    let mut next_version = input
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| existing.version.clone());

    if next_name.chars().count() > 120 {
        return Err("显示名称不能超过 120 个字符".into());
    }
    if next_description.chars().count() > 500 {
        return Err("简介不能超过 500 个字符".into());
    }
    if next_version.chars().count() > 32 {
        return Err("版本号不能超过 32 个字符".into());
    }

    if let Some(replace) = input.replace_package {
        let mut extracted = extract_package(&replace)?;
        if input.name.is_none() && !extracted.name.is_empty() {
            next_name = extracted.name;
        }
        if input.description.is_none() && !extracted.description.is_empty() {
            next_description = extracted.description;
        }
        if input.version.is_none() && !extracted.version.is_empty() {
            next_version = extracted.version;
        }
        if extracted.format == "markdown" && !extracted.has_frontmatter {
            let wrapped = prepend_frontmatter(
                &existing.slug,
                &next_description,
                &next_version,
                &extracted.skill_md,
            );
            let bytes = wrapped.into_bytes();
            extracted.total_bytes = bytes.len() as u64;
            extracted.files.insert("SKILL.md".into(), bytes);
        }
        write_package_dir(&existing.slug, &extracted.files)?;
        next_files = extracted.files.keys().cloned().collect();
        next_total_bytes = extracted.total_bytes;
        next_source_kind = extracted.format;
    } else if let Some(skill_md) = input.skill_md {
        if skill_md.trim().is_empty() {
            return Err("SKILL.md 内容不能为空".into());
        }
        if skill_md.len() > MAX_SKILL_MD_BYTES {
            return Err("SKILL.md 超过 1 MB 上限".into());
        }
        let dir = skill_dir(&existing.slug);
        std::fs::create_dir_all(&dir).map_err(|error| format!("创建 Skill 目录失败：{error}"))?;
        let path = dir.join("SKILL.md");
        agents::files::write_atomic(&path, skill_md.as_bytes())?;
        if !next_files.iter().any(|file| file == "SKILL.md") {
            next_files.insert(0, "SKILL.md".into());
        }
        if let Ok(files) = read_package_files(&existing.slug) {
            next_total_bytes = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
            next_files = files.into_iter().map(|(path, _)| path).collect();
        }
    }

    let mut updated_out = None;
    super::try_update(|config| {
        let Some(entry) = config.custom_skills.iter_mut().find(|item| item.id == id) else {
            return Err("未找到该自定义 Skill".into());
        };
        entry.name = next_name;
        entry.description = next_description;
        entry.version = next_version;
        entry.files = next_files;
        entry.total_bytes = next_total_bytes;
        entry.source_kind = next_source_kind;
        entry.updated_at = crate::server::logging::now_ms();
        updated_out = Some(entry.clone());
        Ok(())
    })?;
    updated_out.ok_or_else(|| "未找到该自定义 Skill".into())
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<Value, String> {
    let mut updated = None;
    super::try_update(|config| {
        let Some(entry) = config.custom_skills.iter_mut().find(|item| item.id == id) else {
            return Err("未找到该自定义 Skill".into());
        };
        entry.enabled = enabled;
        entry.updated_at = crate::server::logging::now_ms();
        updated = Some(entry.clone());
        Ok(())
    })?;
    updated
        .map(|entry| service_info(&entry))
        .ok_or_else(|| "未找到该自定义 Skill".into())
}

pub fn delete(id: &str) -> Result<CustomSkillRecord, String> {
    let mut removed = None;
    super::try_update(|config| {
        let Some(index) = config.custom_skills.iter().position(|item| item.id == id) else {
            return Err("未找到该自定义 Skill".into());
        };
        removed = Some(config.custom_skills.remove(index));
        Ok(())
    })?;
    let record = removed.ok_or_else(|| "未找到该自定义 Skill".to_string())?;
    let dir = skill_dir(&record.slug);
    if dir.exists() && !std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok(record)
}

pub fn read_skill_markdown(slug: &str) -> Option<String> {
    let path = skill_dir(slug).join("SKILL.md");
    let bytes = std::fs::read(path).ok()?;
    String::from_utf8(bytes).ok()
}

pub fn read_package_files(slug: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let root = skill_dir(slug);
    if !root.is_dir() || !root.join("SKILL.md").is_file() {
        return Err("本地 Skill 包文件缺失，请先在详情页重新上传".into());
    }
    let mut out = Vec::new();
    collect_files(&root, &root, &mut out)?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

fn collect_files(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("读取 Skill 目录失败：{error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("Skill 目录包含符号链接，拒绝读取".into());
        }
        if meta.is_dir() {
            collect_files(base, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|_| "计算 Skill 相对路径失败".to_string())?;
            let mut parts = Vec::new();
            for component in rel.components() {
                match component {
                    Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
                    _ => return Err("Skill 文件路径无效".into()),
                }
            }
            let rel_posix = parts.join("/");
            if rel_posix == MANAGED_MARKER_FILE {
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|error| format!("读取 {rel_posix} 失败：{error}"))?;
            out.push((rel_posix, bytes));
        }
    }
    Ok(())
}

pub fn service_info(record: &CustomSkillRecord) -> Value {
    let missing = !package_exists(&record.slug);
    json!({
        "id": record.id,
        "protocol": "skill",
        "key": format!("{}:skill", record.id),
        "custom": true,
        "name": record.name,
        "description": record.description,
        "enabled": record.enabled,
        "capability_count": 0,
        "endpoint": "",
        "package_name": record.slug,
        "version": record.version,
        "timeout_seconds": 0,
        "standalone": true,
        "requires_api_key": false,
        "files": record.files,
        "file_count": record.files.len(),
        "total_bytes": record.total_bytes,
        "source_kind": record.source_kind,
        "package_missing": missing,
        "updated_at": record.updated_at,
    })
}

pub fn detail_info(record: &CustomSkillRecord) -> Value {
    let missing = !package_exists(&record.slug);
    json!({
        "id": record.id,
        "slug": record.slug,
        "name": record.name,
        "description": record.description,
        "version": record.version,
        "files": record.files,
        "total_bytes": record.total_bytes,
        "source_kind": record.source_kind,
        "package_missing": missing,
        "enabled": record.enabled,
        "created_at": record.created_at,
        "updated_at": record.updated_at,
        "skill_md": read_skill_markdown(&record.slug).unwrap_or_default(),
    })
}
