//! 已安装插件目录的安全 ZIP 打包导出工具。
//!
//! ── 安全边界 ──────────────────────────────────────────────────
//! - 只允许打包注册表中已登记的插件版本目录，不接受任意磁盘路径。
//! - 拒绝符号链接（含根目录本身），防止借由插件目录内的软链读取宿主文件。
//! - 统一使用 POSIX `/` 路径分隔符，并按字典序写入条目，确保结果跨平台可复现。
//! - 对文件数与总字节数施加显式上限，避免异常大包占满内存。

use std::io::{Cursor, Write};
use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::install::{plugins_dir, PackRegistry};
use super::update::MAX_PACK_BYTES;

pub const MAX_PACK_EXPORT_ENTRIES: usize = 1024;

/// 生成安全的 ZIP 下载文件名：仅保留 ASCII 字母、数字、`-`、`_`、`.`。
pub fn safe_zip_filename(id: &str, version: &str) -> String {
    let clean = |raw: &str, fallback: &str| -> String {
        let mut out = String::with_capacity(raw.len());
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                out.push(ch);
            } else {
                out.push('-');
            }
        }
        let trimmed = out.trim_matches(['.', '-']);
        if trimmed.is_empty() {
            fallback.to_string()
        } else {
            trimmed.to_string()
        }
    };
    let safe_id = clean(id, "plugin");
    let safe_ver = clean(version, "0.0.0");
    format!("{safe_id}-{safe_ver}.zip")
}

/// 将导出的 ZIP 字节封装为管理接口通用的 JSON 响应载荷（兼容桌面端 Tauri IPC、远端代理与网页端）。
pub fn export_zip_json(filename: String, bytes: Vec<u8>) -> Value {
    let size = bytes.len();
    let zip_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    json!({
        "filename": filename,
        "zipBase64": zip_base64,
        "size": size,
    })
}

fn is_safe_segment(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains("..")
        && !raw.starts_with('.')
}

/// 递归将 `dir` 下的常规文件打成 ZIP 字节。
pub fn zip_dir_bytes(
    dir: &Path,
    max_bytes: usize,
    max_entries: usize,
) -> Result<Vec<u8>, String> {
    let root_meta = std::fs::symlink_metadata(dir)
        .map_err(|_| "插件安装目录不存在，可能已被移动或删除".to_string())?;
    if root_meta.file_type().is_symlink() {
        return Err("插件安装目录是符号链接，已拒绝导出".to_string());
    }
    if !root_meta.is_dir() {
        return Err("插件安装路径不是目录".to_string());
    }

    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    collect_files(dir, dir, max_entries, &mut files)?;
    if files.is_empty() {
        return Err("插件安装目录为空，无法导出".to_string());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut total_uncompressed: usize = 0;
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated);
        for (rel, path) in files {
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|e| format!("读取插件文件信息失败（{rel}）：{e}"))?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!("插件目录包含不安全的文件项（{rel}），已拒绝导出"));
            }
            let len = meta.len() as usize;
            total_uncompressed = total_uncompressed.saturating_add(len);
            if total_uncompressed > max_bytes.saturating_mul(4) {
                return Err("插件解压体积超出导出上限".to_string());
            }
            let data =
                std::fs::read(&path).map_err(|e| format!("读取插件文件失败（{rel}）：{e}"))?;
            writer
                .start_file(&rel, options)
                .map_err(|e| format!("写入 ZIP 条目失败（{rel}）：{e}"))?;
            writer
                .write_all(&data)
                .map_err(|e| format!("写入 ZIP 内容失败（{rel}）：{e}"))?;
        }
        writer
            .finish()
            .map_err(|e| format!("完成 ZIP 打包失败：{e}"))?;
    }

    let bytes = cursor.into_inner();
    if bytes.is_empty() || bytes.len() > max_bytes {
        return Err(format!(
            "导出 ZIP 体积超出 {} MiB 上限",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(bytes)
}

fn collect_files(
    root: &Path,
    current: &Path,
    max_entries: usize,
    out: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(current)
        .map_err(|e| format!("读取插件目录失败：{e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历插件目录失败：{e}"))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("读取条目信息失败：{e}"))?;
        if meta.file_type().is_symlink() {
            return Err("插件目录包含符号链接，已拒绝导出".to_string());
        }
        if meta.is_dir() {
            collect_files(root, &path, max_entries, out)?;
        } else if meta.is_file() {
            if out.len() >= max_entries {
                return Err("插件文件数量超出导出上限".to_string());
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "计算插件相对路径失败".to_string())?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if rel_posix.is_empty() || rel_posix.contains("..") || rel_posix.starts_with('/') {
                return Err("插件目录包含非法相对路径".to_string());
            }
            out.push((rel_posix, path));
        }
    }
    Ok(())
}

/// 导出已安装的提供商插件包（Native / WASM）为 ZIP 字节与建议文件名。
pub fn export_pack_zip(pack_id: &str) -> Result<(String, Vec<u8>), String> {
    let id = pack_id.trim();
    if id.is_empty() {
        return Err("缺少插件包 id".to_string());
    }
    let registry = PackRegistry::load();
    let Some(pack) = registry.packs.iter().find(|p| p.id == id) else {
        return Err("未找到对应的已安装插件包".to_string());
    };
    if !is_safe_segment(&pack.id) || !is_safe_segment(&pack.version) {
        return Err("插件包标识或版本号包含非法路径字符".to_string());
    }
    let dir = plugins_dir().join(&pack.id).join(&pack.version);
    let bytes = zip_dir_bytes(&dir, MAX_PACK_BYTES, MAX_PACK_EXPORT_ENTRIES)?;
    Ok((safe_zip_filename(&pack.id, &pack.version), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn safe_zip_filename_sanitizes_unsafe_chars() {
        assert_eq!(
            safe_zip_filename("agent2api-intern-inkstone", "0.8.3"),
            "agent2api-intern-inkstone-0.8.3.zip"
        );
        assert_eq!(
            safe_zip_filename("../evil/id", "1.0.0"),
            "evil-id-1.0.0.zip"
        );
        assert_eq!(safe_zip_filename("", ""), "plugin-0.0.0.zip");
    }

    #[test]
    fn zip_dir_bytes_roundtrips_nested_files_in_sorted_order() {
        let dir = std::env::temp_dir().join(format!(
            "agent2api-export-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("pack.json"), b"{\"id\":\"demo\"}").unwrap();
        std::fs::write(dir.join("bin").join("plugin.wasm"), b"\0asm").unwrap();

        let bytes = zip_dir_bytes(&dir, 1024 * 1024, 32).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            names.push((file.name().to_string(), content));
        }
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].0, "bin/plugin.wasm");
        assert_eq!(names[0].1, b"\0asm");
        assert_eq!(names[1].0, "pack.json");
        assert_eq!(names[1].1, b"{\"id\":\"demo\"}");
    }

    #[cfg(unix)]
    #[test]
    fn zip_dir_bytes_rejects_symlinks() {
        let base = std::env::temp_dir().join(format!(
            "agent2api-export-symlink-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = base.join("pack");
        let outside = base.join("secret.txt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("leak.txt")).unwrap();

        let err = zip_dir_bytes(&dir, 1024 * 1024, 32).unwrap_err();
        let _ = std::fs::remove_dir_all(&base);
        assert!(err.contains("符号链接"));
    }
}
