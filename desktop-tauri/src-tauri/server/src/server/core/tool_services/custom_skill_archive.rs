//! 自定义 Skill 包解析器：ZIP 安全解压、顶层目录剥离、Markdown YAML frontmatter 读写。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};

use base64::Engine;
use serde_json::Value;

use super::custom_skill::{
    PackageSourceInput, MANAGED_MARKER_FILE, MAX_FILES_PER_SKILL, MAX_SKILL_MD_BYTES,
    MAX_UNPACKED_BYTES, MAX_ZIP_BYTES, RESERVED_SLUGS,
};

pub(super) struct ExtractedPackage {
    pub format: String,
    pub files: BTreeMap<String, Vec<u8>>,
    pub total_bytes: u64,
    pub suggested_slug: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub has_frontmatter: bool,
    pub skill_md: String,
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(['-', '_']).to_string();
    let sliced: String = trimmed.chars().take(64).collect();
    if sliced.is_empty() || RESERVED_SLUGS.iter().any(|r| r.eq_ignore_ascii_case(&sliced)) {
        "custom-skill".into()
    } else {
        sliced
    }
}

fn filename_stem(filename: &str) -> String {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim();
    let stem = base
        .strip_suffix(".zip")
        .or_else(|| base.strip_suffix(".ZIP"))
        .or_else(|| base.strip_suffix(".md"))
        .or_else(|| base.strip_suffix(".MD"))
        .unwrap_or(base);
    if stem.eq_ignore_ascii_case("skill") {
        String::new()
    } else {
        stem.to_string()
    }
}

pub(super) fn parse_frontmatter(content: &str) -> (Option<String>, Option<String>, Option<String>) {
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = normalized.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None, None);
    }
    let mut name = None;
    let mut description = None;
    let mut version = None;
    let mut in_metadata = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            in_metadata = trimmed == "metadata:";
            if let Some(value) = extract_yaml_scalar(trimmed, "name") {
                name = Some(value);
            } else if let Some(value) = extract_yaml_scalar(trimmed, "description") {
                description = Some(value);
            } else if let Some(value) = extract_yaml_scalar(trimmed, "version") {
                version = Some(value);
            }
        } else if in_metadata {
            if let Some(value) = extract_yaml_scalar(trimmed, "version") {
                if version.is_none() {
                    version = Some(value);
                }
            }
        }
    }
    (name, description, version)
}

fn extract_yaml_scalar(line: &str, key: &str) -> Option<String> {
    let rest = line.strip_prefix(key)?.strip_prefix(':')?;
    let value = rest.trim();
    if value.is_empty() || matches!(value, "|" | ">" | "|-" | ">-") {
        return None;
    }
    let unquoted = if (value.starts_with('"') && value.ends_with('"') && value.len() >= 2)
        || (value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2)
    {
        &value[1..value.len() - 1]
    } else {
        value
    };
    let clean = unquoted.trim();
    (!clean.is_empty()).then(|| clean.to_string())
}

fn yaml_quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
    format!("\"{escaped}\"")
}

pub(super) fn prepend_frontmatter(slug: &str, description: &str, version: &str, body: &str) -> String {
    let desc = if description.trim().is_empty() {
        slug
    } else {
        description.trim()
    };
    let ver = if version.trim().is_empty() {
        "1.0.0"
    } else {
        version.trim()
    };
    format!(
        "---\nname: {slug}\ndescription: {}\nmetadata:\n  version: {}\n---\n\n{}",
        yaml_quote(desc),
        yaml_quote(ver),
        body.strip_prefix('\u{feff}').unwrap_or(body)
    )
}

fn normalize_zip_path(raw: &str) -> Result<Option<String>, String> {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return Ok(None);
    }
    if trimmed.starts_with('/') || trimmed.contains('\0') {
        return Err(format!("压缩包包含不安全路径：{raw}"));
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') || segment.chars().any(char::is_control) {
            return Err(format!("压缩包包含越界或非法路径：{raw}"));
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return Ok(None);
    }
    if segments[0] == "__MACOSX"
        || segments.iter().any(|part| matches!(*part, ".DS_Store" | "Thumbs.db"))
    {
        return Ok(None);
    }
    let joined = segments.join("/");
    if joined == MANAGED_MARKER_FILE {
        return Ok(None);
    }
    Ok(Some(joined))
}

pub(super) fn extract_package(source: &PackageSourceInput) -> Result<ExtractedPackage, String> {
    match source.format.trim().to_ascii_lowercase().as_str() {
        "markdown" | "md" => extract_markdown(source),
        "zip" => extract_zip(source),
        _ => Err("仅支持上传 ZIP 压缩包或 SKILL.md 文件".into()),
    }
}

fn extract_markdown(source: &PackageSourceInput) -> Result<ExtractedPackage, String> {
    let text = source
        .content_text
        .as_deref()
        .ok_or("缺少 SKILL.md 文件内容")?;
    if text.trim().is_empty() {
        return Err("SKILL.md 文件内容不能为空".into());
    }
    if text.len() > MAX_SKILL_MD_BYTES {
        return Err("SKILL.md 文件超过 1 MB 上限".into());
    }
    let (fm_name, fm_desc, fm_ver) = parse_frontmatter(text);
    let has_frontmatter = fm_name.is_some() && fm_desc.is_some();
    let stem = filename_stem(&source.filename);
    let suggested_slug = sanitize_slug(
        fm_name
            .as_deref()
            .filter(|v| !v.is_empty())
            .or_else(|| (!stem.is_empty()).then_some(stem.as_str()))
            .unwrap_or("custom-skill"),
    );
    let name = fm_name
        .clone()
        .unwrap_or_else(|| if !stem.is_empty() { stem } else { suggested_slug.clone() });
    let description = fm_desc.unwrap_or_default();
    let version = fm_ver.unwrap_or_else(|| "1.0.0".into());
    let bytes = text.as_bytes().to_vec();
    let total_bytes = bytes.len() as u64;
    let mut files = BTreeMap::new();
    files.insert("SKILL.md".into(), bytes);
    Ok(ExtractedPackage {
        format: "markdown".into(),
        files,
        total_bytes,
        suggested_slug,
        name,
        description,
        version,
        has_frontmatter,
        skill_md: text.to_string(),
    })
}

fn extract_zip(source: &PackageSourceInput) -> Result<ExtractedPackage, String> {
    let raw_b64 = source
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or("缺少 ZIP 文件内容")?;
    let max_b64_len = (MAX_ZIP_BYTES + 2) / 3 * 4 + 64;
    if raw_b64.len() > max_b64_len {
        return Err("Skill 压缩包不能超过 10 MB".into());
    }
    let zip_bytes = base64::engine::general_purpose::STANDARD
        .decode(raw_b64)
        .map_err(|_| "ZIP 文件编码无效".to_string())?;
    if zip_bytes.len() > MAX_ZIP_BYTES {
        return Err("Skill 压缩包不能超过 10 MB".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|_| "无法解析 ZIP 压缩包，请确认文件完整".to_string())?;
    let mut raw_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_bytes: usize = 0;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| "读取压缩包条目失败".to_string())?;
        if entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err("压缩包包含符号链接，已拒绝上传".into());
        }
        let Some(rel_path) = normalize_zip_path(entry.name())? else {
            continue;
        };
        if raw_files.len() >= MAX_FILES_PER_SKILL {
            return Err(format!("Skill 压缩包内文件数量不能超过 {MAX_FILES_PER_SKILL} 个"));
        }
        let remaining = MAX_UNPACKED_BYTES.saturating_sub(total_bytes);
        let mut buf = Vec::new();
        entry
            .by_ref()
            .take((remaining + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|_| format!("解压文件失败：{rel_path}"))?;
        if buf.len() > remaining {
            return Err("Skill 解压后总大小超过 25 MB 上限".into());
        }
        total_bytes += buf.len();
        raw_files.insert(rel_path, buf);
    }

    if raw_files.is_empty() {
        return Err("压缩包内没有可用文件".into());
    }

    let mut stripped_root: Option<String> = None;
    let files = if raw_files.contains_key("SKILL.md") {
        raw_files
    } else {
        let first_segments: BTreeSet<&str> = raw_files
            .keys()
            .filter_map(|path| path.split_once('/').map(|(head, _)| head))
            .collect();
        let all_nested = raw_files.keys().all(|path| path.contains('/'));
        if all_nested && first_segments.len() == 1 {
            let top = first_segments.into_iter().next().unwrap_or("");
            let prefix = format!("{top}/");
            if raw_files.contains_key(&format!("{prefix}SKILL.md")) {
                stripped_root = Some(top.to_string());
                raw_files
                    .into_iter()
                    .map(|(path, bytes)| {
                        (path.strip_prefix(&prefix).unwrap_or(&path).to_string(), bytes)
                    })
                    .collect()
            } else {
                raw_files
            }
        } else {
            raw_files
        }
    };

    let skill_md_bytes = files
        .get("SKILL.md")
        .ok_or("压缩包中未找到 SKILL.md，请确认上传的是有效的 Agent Skill 包")?;
    if skill_md_bytes.len() > MAX_SKILL_MD_BYTES {
        return Err("压缩包内的 SKILL.md 超过 1 MB 上限".into());
    }
    let skill_md = String::from_utf8(skill_md_bytes.clone())
        .map_err(|_| "SKILL.md 必须是 UTF-8 编码文本".to_string())?;
    let (fm_name, fm_desc, fm_ver) = parse_frontmatter(&skill_md);
    let has_frontmatter = fm_name.is_some() && fm_desc.is_some();

    let skill_json = files
        .get("skill.json")
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    let json_name = skill_json
        .as_ref()
        .and_then(|v| v.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let json_ver = skill_json
        .as_ref()
        .and_then(|v| v.get("version").and_then(Value::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);

    let stem = filename_stem(&source.filename);
    let suggested_slug = sanitize_slug(
        fm_name
            .as_deref()
            .or(json_name.as_deref())
            .or(stripped_root.as_deref())
            .or_else(|| (!stem.is_empty()).then_some(stem.as_str()))
            .unwrap_or("custom-skill"),
    );
    let name = fm_name
        .or(json_name)
        .or(stripped_root)
        .unwrap_or_else(|| if !stem.is_empty() { stem } else { suggested_slug.clone() });
    let description = fm_desc.unwrap_or_default();
    let version = fm_ver.or(json_ver).unwrap_or_else(|| "1.0.0".into());

    Ok(ExtractedPackage {
        format: "zip".into(),
        files,
        total_bytes: total_bytes as u64,
        suggested_slug,
        name,
        description,
        version,
        has_frontmatter,
        skill_md,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(entries: &[(&str, &str)]) -> String {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, body) in entries {
                writer.start_file(*name, options).expect("start_file");
                writer.write_all(body.as_bytes()).expect("write");
            }
            writer.finish().expect("finish");
        }
        base64::engine::general_purpose::STANDARD.encode(cursor.into_inner())
    }

    #[test]
    fn unwraps_single_root_folder_and_parses_frontmatter() {
        let zip_b64 = make_zip(&[
            (
                "my-review-skill/SKILL.md",
                "---\nname: code-review\ndescription: \"Review PR diffs\"\nmetadata:\n  version: \"2.1.0\"\n---\n\n# Review\n",
            ),
            ("my-review-skill/references/checklist.md", "- Check tests\n"),
            ("__MACOSX/my-review-skill/._SKILL.md", "junk"),
        ]);
        let info = super::super::custom_skill::inspect(&PackageSourceInput {
            format: "zip".into(),
            filename: "my-review-skill.zip".into(),
            content_base64: Some(zip_b64),
            content_text: None,
        })
        .expect("inspect ok");
        assert_eq!(info["suggested_slug"], "code-review");
        assert_eq!(info["description"], "Review PR diffs");
        assert_eq!(info["version"], "2.1.0");
        assert_eq!(info["has_frontmatter"], true);
        let files = info["files"].as_array().expect("files");
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|v| v == "SKILL.md"));
        assert!(files.iter().any(|v| v == "references/checklist.md"));
    }

    #[test]
    fn rejects_zip_slip_and_missing_skill_md() {
        let slip = make_zip(&[("../evil.txt", "oops"), ("SKILL.md", "---\nname: x\ndescription: y\n---")]);
        assert!(super::super::custom_skill::inspect(&PackageSourceInput {
            format: "zip".into(),
            filename: "bad.zip".into(),
            content_base64: Some(slip),
            content_text: None,
        })
        .is_err());

        let missing = make_zip(&[("README.md", "no skill")]);
        assert!(super::super::custom_skill::inspect(&PackageSourceInput {
            format: "zip".into(),
            filename: "missing.zip".into(),
            content_base64: Some(missing),
            content_text: None,
        })
        .is_err());
    }

    #[test]
    fn wraps_markdown_without_frontmatter() {
        let wrapped = prepend_frontmatter("demo-skill", "Demo helper", "1.0.0", "# Hello\n");
        let (name, desc, ver) = parse_frontmatter(&wrapped);
        assert_eq!(name.as_deref(), Some("demo-skill"));
        assert_eq!(desc.as_deref(), Some("Demo helper"));
        assert_eq!(ver.as_deref(), Some("1.0.0"));
    }
}
