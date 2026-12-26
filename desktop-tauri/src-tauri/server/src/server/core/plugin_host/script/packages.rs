use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path};

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};

use super::storage::{Package, PackageSource};

pub const MAX_PACKAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 4096;

pub fn package_name(name: &str) -> bool {
    if name.len() > 180 || name.is_empty() {
        return false;
    }
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || b"-_.".contains(&ch))
            && !part.starts_with('.')
            && !part.starts_with('-')
    };
    if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('/')
            .is_some_and(|(scope, package)| valid(scope) && valid(package))
    } else {
        valid(name)
    }
}

pub fn package_id(name: &str) -> String {
    format!(
        "script-{}",
        &format!("{:x}", Sha256::digest(name.as_bytes()))[..24]
    )
}

pub async fn download(name: &str, requested_version: &str) -> Result<Package, String> {
    if !package_name(name) {
        return Err("请输入有效的 npm 插件包名".into());
    }
    if requested_version.len() > 80
        || !requested_version
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b".-_".contains(&ch))
    {
        return Err("插件版本无效".into());
    }
    let selector = if requested_version.is_empty() {
        "latest"
    } else {
        requested_version
    };
    let url = format!(
        "https://registry.npmjs.org/{}/{selector}",
        name.replace('/', "%2f")
    );
    super::operations::stage("package", "正在读取脚本插件版本");
    let fetched = match super::download::npm_metadata(&url).await? {
        Some(bytes) => Some(bytes),
        None => super::download::npm_metadata_live(&url).await?,
    };
    let Some(bytes) = fetched else {
        return super::distribution::download(name, requested_version).await;
    };
    let metadata: Value = serde_json::from_slice(&bytes).map_err(|_| "npm 插件信息无法解析")?;
    if metadata["name"].as_str() != Some(name) {
        return Err("npm 返回的插件包名不匹配".into());
    }
    let version = metadata["version"]
        .as_str()
        .filter(|value| {
            value.len() <= 80
                && value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b".-_".contains(&ch))
        })
        .ok_or("npm 没有返回有效版本")?
        .to_string();
    let tarball = metadata["dist"]["tarball"]
        .as_str()
        .ok_or("npm 没有提供下载地址")?;
    let parsed = url::Url::parse(tarball).map_err(|_| "npm 下载地址无效")?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("registry.npmjs.org")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("脚本插件下载地址不属于 npm 官方源".into());
    }
    let integrity = metadata["dist"]["integrity"]
        .as_str()
        .ok_or("npm 插件缺少完整性校验值")?
        .to_string();
    super::operations::stage("package", "正在下载脚本插件");
    let archive = super::download::bytes(tarball, MAX_PACKAGE_BYTES, None).await?;
    verify_integrity(&archive, &integrity)?;
    store_archive(archive, Some((name.to_string(), version)), None).await
}

pub(super) async fn store_archive(
    archive: Vec<u8>,
    expected: Option<(String, String)>,
    source: Option<PackageSource>,
) -> Result<Package, String> {
    tokio::task::spawn_blocking(move || {
        let root = super::root().join("packages");
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let temporary = tempfile::tempdir_in(&root).map_err(|error| error.to_string())?;
        let local_or_uploaded = matches!(
            source,
            Some(PackageSource::Local { .. } | PackageSource::Uploaded { .. })
        );
        let expected_root = if matches!(source, Some(PackageSource::Github { .. })) || local_or_uploaded {
            None
        } else {
            Some("package")
        };
        unpack(&archive, temporary.path(), expected_root, local_or_uploaded, local_or_uploaded)?;
        let manifest = validate_manifest(temporary.path(), expected.as_ref())?;
        let name = manifest.name;
        let version = manifest.version;
        let id = package_id(&name);
        let directory = format!("{id}/{}", &format!("{:x}", Sha256::digest(&archive))[..24]);
        let destination = root.join(&directory);
        std::fs::create_dir_all(destination.parent().ok_or("插件目录无效")?)
            .map_err(|error| error.to_string())?;
        if destination.exists() {
            validate_manifest(&destination, Some(&(name.clone(), version.clone())))?;
        } else {
            std::fs::rename(temporary.path(), &destination).map_err(|error| error.to_string())?;
        }
        let icon = super::icons::manifest(&destination);
        Ok(Package {
            id, name, version, icon, provider_icons: Default::default(), source, directory, enabled: true,
            installed_at: crate::server::logging::now_ms(),
            providers: Vec::new(), disabled_providers: Vec::new(),
            options: serde_json::json!({}), provider_options: serde_json::json!({}),
            settings_schema: serde_json::json!({}), provider_aliases: Default::default(), error: None,
        })
    })
    .await
    .map_err(|error| format!("解包任务中断：{error}"))?
}

pub fn preview_archive(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() || bytes.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "脚本插件包必须为非空且不超过 {} MiB 的 .tgz / .tar.gz / .tar 压缩包",
            MAX_PACKAGE_BYTES / (1024 * 1024)
        ));
    }
    let temporary = tempfile::tempdir().map_err(|error| format!("创建预览临时目录失败：{error}"))?;
    unpack(bytes, temporary.path(), None, true, true)?;
    let manifest = validate_manifest(temporary.path(), None)?;
    let id = package_id(&manifest.name);
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let existing = super::storage::read()
        .ok()
        .and_then(|registry| registry.packages.into_iter().find(|item| item.id == id));
    Ok(json!({
        "id": id,
        "name": manifest.name,
        "version": manifest.version,
        "description": manifest.description,
        "signed": false,
        "sha256": sha256,
        "previousVersion": existing.as_ref().map(|item| item.version.clone()),
        "enabled": existing.as_ref().map(|item| item.enabled).unwrap_or(true),
        "kind": "script_archive",
    }))
}

pub(super) fn verify_integrity(bytes: &[u8], value: &str) -> Result<(), String> {
    for item in value.split_whitespace() {
        let Some((algorithm, expected)) = item.split_once('-') else {
            continue;
        };
        let Ok(expected) = base64::engine::general_purpose::STANDARD.decode(expected) else {
            continue;
        };
        let actual = match algorithm {
            "sha512" => Sha512::digest(bytes).to_vec(),
            "sha256" => Sha256::digest(bytes).to_vec(),
            _ => continue,
        };
        if actual == expected {
            return Ok(());
        }
    }
    Err("脚本插件完整性校验失败，未安装或运行".into())
}

#[derive(Debug)]
struct ManifestInfo {
    name: String,
    version: String,
    description: Option<String>,
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B
}

fn normalized_components(path: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let mut parts = Vec::new();
    let mut started = false;
    for component in path.components() {
        match component {
            Component::CurDir if !started => continue,
            Component::Normal(segment) => {
                started = true;
                let text = segment.to_string_lossy();
                if text.is_empty() || text.contains([':', '\\']) {
                    return Err("脚本插件包含越界文件路径".into());
                }
                parts.push(segment.to_os_string());
            }
            _ => return Err("脚本插件包含越界文件路径".into()),
        }
    }
    Ok(parts)
}

fn detect_strip_root<R: Read>(reader: R) -> Result<Option<String>, String> {
    let mut archive = tar::Archive::new(reader);
    let mut single_root: Option<String> = None;
    let mut multiple_roots = false;
    let mut has_root_file = false;
    let mut has_root_manifest = false;
    let mut has_any_file = false;
    for (index, entry) in archive
        .entries()
        .map_err(|error| format!("脚本插件压缩包无法解析：{error}"))?
        .enumerate()
    {
        if index >= MAX_ARCHIVE_ENTRIES {
            return Err("脚本插件文件数量过多".into());
        }
        let entry = entry.map_err(|error| format!("脚本插件压缩包条目损坏：{error}"))?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|error| format!("脚本插件压缩包路径无效：{error}"))?
            .into_owned();
        let parts = normalized_components(&path)?;
        if parts.is_empty() {
            continue;
        }
        if kind.is_dir() {
            let first = parts[0].to_string_lossy().into_owned();
            if let Some(existing) = &single_root {
                if existing != &first {
                    multiple_roots = true;
                }
            } else {
                single_root = Some(first);
            }
            continue;
        }
        if !kind.is_file() {
            return Err("脚本插件包含链接、重复路径或特殊文件".into());
        }
        has_any_file = true;
        let first = parts[0].to_string_lossy().into_owned();
        if parts.len() == 1 {
            has_root_file = true;
            if first.eq_ignore_ascii_case("package.json") {
                has_root_manifest = true;
            }
        }
        if let Some(existing) = &single_root {
            if existing != &first {
                multiple_roots = true;
            }
        } else {
            single_root = Some(first);
        }
    }
    if !has_any_file {
        return Err("脚本插件压缩包为空".into());
    }
    if !multiple_roots && !has_root_file {
        return Ok(single_root);
    }
    if has_root_manifest {
        return Ok(None);
    }
    Err("脚本插件压缩包必须包含单一顶层目录，或在根目录包含 package.json".into())
}

fn unpack(
    bytes: &[u8],
    directory: &Path,
    expected_root: Option<&str>,
    allow_plain_tar: bool,
    allow_flat_root: bool,
) -> Result<(), String> {
    if bytes.starts_with(b"PK") {
        return Err("这是 .zip 压缩包，不是 .tgz / .tar.gz / .tar 脚本插件包".into());
    }
    let gzipped = is_gzip(bytes);
    if !gzipped && !allow_plain_tar {
        return Err("脚本插件归档不是有效的 gzip 压缩包".into());
    }
    let strip_root = if let Some(expected) = expected_root {
        Some(expected.to_string())
    } else if allow_flat_root {
        if gzipped {
            detect_strip_root(flate2::read::GzDecoder::new(bytes))?
        } else {
            detect_strip_root(std::io::Cursor::new(bytes))?
        }
    } else {
        None
    };
    let require_single_root = expected_root.is_some() || !allow_flat_root;
    if gzipped {
        unpack_reader(
            flate2::read::GzDecoder::new(bytes),
            directory,
            strip_root.as_deref(),
            require_single_root,
        )
    } else {
        unpack_reader(
            std::io::Cursor::new(bytes),
            directory,
            strip_root.as_deref(),
            require_single_root,
        )
    }
}

fn unpack_reader<R: Read>(
    reader: R,
    directory: &Path,
    expected_root: Option<&str>,
    require_single_root: bool,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    let mut root: Option<String> = expected_root.map(str::to_string);
    let mut total = 0u64;
    let mut seen = HashSet::new();
    for (index, entry) in archive
        .entries()
        .map_err(|error| format!("脚本插件压缩包无法解析：{error}"))?
        .enumerate()
    {
        if index >= MAX_ARCHIVE_ENTRIES {
            return Err("脚本插件文件数量过多".into());
        }
        let mut entry = entry.map_err(|error| format!("脚本插件压缩包条目损坏：{error}"))?;
        // GitHub 的 git archive 带全局 PAX 提交信息，它不属于源码根目录。
        if entry.header().entry_type().is_pax_global_extensions()
            || entry.header().entry_type().is_pax_local_extensions()
        {
            if entry.size() > 64 * 1024 {
                return Err("脚本插件归档元数据过大".into());
            }
            continue;
        }
        let path = entry
            .path()
            .map_err(|error| error.to_string())?
            .into_owned();
        let parts = normalized_components(&path)?;
        if parts.is_empty() {
            continue;
        }
        let rel_slice: &[std::ffi::OsString] = if require_single_root || expected_root.is_some() {
            let first = parts[0].to_string_lossy();
            if expected_root.is_some_and(|expected| first != expected)
                || root.as_ref().is_some_and(|expected| expected != &first)
            {
                return Err("脚本插件必须位于单一合法根目录中".into());
            }
            if root.is_none() {
                root = Some(first.into_owned());
            }
            &parts[1..]
        } else {
            &parts[..]
        };
        if rel_slice.is_empty() {
            continue;
        }
        let mut relative = std::path::PathBuf::new();
        for segment in rel_slice {
            relative.push(segment);
        }
        let text = relative.to_string_lossy();
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() || !seen.insert(text.to_ascii_lowercase()) {
            return Err("脚本插件包含链接、重复路径或特殊文件".into());
        }
        total = total.saturating_add(entry.size());
        if total > MAX_UNPACKED_BYTES {
            return Err("脚本插件解包大小超过限制".into());
        }
        let destination = directory.join(&relative);
        std::fs::create_dir_all(destination.parent().ok_or("插件文件路径无效")?)
            .map_err(|error| error.to_string())?;
        let mut content = Vec::new();
        entry
            .by_ref()
            .take(MAX_UNPACKED_BYTES + 1)
            .read_to_end(&mut content)
            .map_err(|error| error.to_string())?;
        if content.len() as u64 > MAX_UNPACKED_BYTES {
            return Err("脚本插件文件过大".into());
        }
        std::fs::write(destination, content).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn validate_manifest(
    directory: &Path,
    expected: Option<&(String, String)>,
) -> Result<ManifestInfo, String> {
    let bytes =
        std::fs::read(directory.join("package.json")).map_err(|_| "插件包缺少 package.json")?;
    if bytes.len() > 1024 * 1024 {
        return Err("脚本插件清单过大".into());
    }
    let content = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let package: Value = serde_json::from_slice(content).map_err(|error| {
        format!(
            "脚本插件清单（package.json）无法解析（第 {} 行第 {} 列），可能是插件仓库文件格式有误",
            error.line(),
            error.column()
        )
    })?;
    let name = package["name"].as_str().filter(|name| package_name(name))
        .ok_or("脚本插件清单缺少有效包名")?;
    let version = package["version"].as_str().filter(|version| {
        !version.is_empty() && version.len() <= 80
            && version.bytes().all(|ch| ch.is_ascii_alphanumeric() || b".-_+".contains(&ch))
    }).ok_or("脚本插件清单缺少有效版本")?;
    if expected.is_some_and(|(wanted_name, wanted_version)| name != wanted_name || version != wanted_version) {
        return Err("脚本插件清单与请求的版本信息不一致".into());
    }
    if !super::dependencies::has_valid_entry(directory, &package) {
        return Err("脚本插件缺少有效的 OpenCode（v1 / v2）或 Pi 扩展入口".into());
    }
    let description = package["description"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.chars().filter(|ch| !ch.is_control()).take(300).collect());
    Ok(ManifestInfo {
        name: name.to_string(),
        version: version.to_string(),
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_tar_bytes(entries: &[(&str, &[u8])], gzip: bool) -> Vec<u8> {
        let mut raw = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut raw);
            for (path, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, *path, *data).unwrap();
            }
            builder.finish().unwrap();
        }
        if !gzip {
            return raw;
        }
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn validate_manifest_accepts_utf8_bom() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.js"), "export default {}\n").unwrap();
        let mut raw = vec![0xEF, 0xBB, 0xBF];
        raw.extend_from_slice(br#"{"name":"demo-plugin","version":"1.0.0","main":"./index.js"}"#);
        std::fs::write(dir.path().join("package.json"), raw).unwrap();
        let info = validate_manifest(dir.path(), None).unwrap();
        assert_eq!(info.name, "demo-plugin");
        assert_eq!(info.version, "1.0.0");
    }

    #[test]
    fn validate_manifest_reports_line_and_column_on_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "{\n  \"name\": \"demo\",\n}\n").unwrap();
        let error = validate_manifest(dir.path(), None).unwrap_err();
        assert!(error.contains("脚本插件清单（package.json）无法解析"));
        assert!(error.contains("第 3 行"));
    }

    #[test]
    fn preview_archive_supports_tgz_custom_root_and_plain_tar_flat_root() {
        let pkg = br#"{"name":"@demo/local-pack","version":"1.2.3","description":"Test pack","main":"./index.js"}"#;
        let entry = b"export default {};\n";

        let tgz = build_tar_bytes(&[("package/package.json", pkg), ("package/index.js", entry)], true);
        let p1 = preview_archive(&tgz).unwrap();
        assert_eq!(p1["name"], "@demo/local-pack");
        assert_eq!(p1["version"], "1.2.3");
        assert_eq!(p1["kind"], "script_archive");
        assert_eq!(p1["signed"], false);
        assert_eq!(p1["description"], "Test pack");

        let custom_root = build_tar_bytes(&[("my-plugin/package.json", pkg), ("my-plugin/index.js", entry)], true);
        let p2 = preview_archive(&custom_root).unwrap();
        assert_eq!(p2["name"], "@demo/local-pack");
        assert_eq!(p2["version"], "1.2.3");

        let flat_tar = build_tar_bytes(&[("./package.json", pkg), ("./index.js", entry)], false);
        let p3 = preview_archive(&flat_tar).unwrap();
        assert_eq!(p3["name"], "@demo/local-pack");
        assert_eq!(p3["version"], "1.2.3");
    }

    #[test]
    fn preview_archive_rejects_zip_and_path_traversal() {
        let err = preview_archive(b"PK\x03\x04dummy").unwrap_err();
        assert!(err.contains(".zip"));

        let mut bad_tar = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut bad_tar);
            let mut header = tar::Header::new_gnu();
            let data = b"evil";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            // 手动写入含 .. 的路径头
            let path_bytes = b"../evil.js";
            header.as_gnu_mut().unwrap().name[..path_bytes.len()].copy_from_slice(path_bytes);
            header.set_cksum();
            builder.append(&header, &data[..]).unwrap();
            builder.finish().unwrap();
        }
        let traversal = preview_archive(&bad_tar).unwrap_err();
        assert!(traversal.contains("越界"));
    }
}
