//! Windows MSIX 包名解析、`AppxManifest.xml` 主程序提取与容器内 PowerShell 启动脚本构造。
//! 纯跨平台逻辑（不依赖 Win32 API），可在 Linux / macOS / Windows 统一执行单元测试。

use std::path::Path;

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};

use super::desktop::PROXY_ENV_KEYS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestAppEntry {
    pub app_id: String,
    pub executable: String,
    pub execution_alias: Option<String>,
}

pub fn is_safe_msix_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// 解析 MSIX `PackageFullName`（如 `OpenAI.Codex_26.1201.5006.0_x64__2p2nqsd0c76g0`）。
/// 仅匹配 `OpenAI.Codex` / `OpenAI.CodexBeta` / `OpenAI.Codex.*` 包族。
pub fn parse_msix_package_full_name(full_name: &str) -> Option<(String, [u64; 4], String)> {
    let (left, publisher_id) = full_name.trim().split_once("__")?;
    if !is_safe_msix_token(publisher_id) {
        return None;
    }
    let mut parts = left.split('_');
    let name = parts.next()?.trim();
    let version_str = parts.next()?.trim();
    if !is_safe_msix_token(name) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let matches_codex = lower == "openai.codex"
        || lower.starts_with("openai.codexbeta")
        || lower.starts_with("openai.codex.");
    if !matches_codex {
        return None;
    }
    let mut version = [0u64; 4];
    let segs: Vec<&str> = version_str.split('.').collect();
    if segs.is_empty() || segs.len() > 4 {
        return None;
    }
    for (idx, seg) in segs.iter().enumerate() {
        version[idx] = seg.parse::<u64>().ok()?;
    }
    let family_name = format!("{name}_{publisher_id}");
    Some((name.to_string(), version, family_name))
}

fn unescape_xml_attr(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn extract_xml_attr(tag_text: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_text.as_bytes();
    let target = attr_name.as_bytes();
    let mut i = 0usize;
    while i + target.len() < bytes.len() {
        let prev_ok = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\r' | b'\n' | b'<' | b':');
        if prev_ok && bytes[i..i + target.len()].eq_ignore_ascii_case(target) {
            let mut j = i + target.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let quote = bytes[j];
                    let start = j + 1;
                    if let Some(rel_end) = bytes[start..].iter().position(|b| *b == quote) {
                        let raw = &tag_text[start..start + rel_end];
                        return Some(unescape_xml_attr(raw));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn is_safe_manifest_rel_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with(['/', '\\'])
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return false;
    }
    trimmed
        .split(['/', '\\'])
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn extract_execution_alias(app_block: &str) -> Option<String> {
    let mut cursor = 0usize;
    while let Some(pos) = app_block[cursor..].find("ExecutionAlias") {
        let abs = cursor + pos;
        let tag_start = app_block[..abs].rfind('<').unwrap_or(abs);
        let tag_end = app_block[abs..].find('>').map(|off| abs + off + 1)?;
        let tag = &app_block[tag_start..tag_end];
        if let Some(alias) = extract_xml_attr(tag, "Alias") {
            let trimmed = alias.trim();
            if !trimmed.is_empty()
                && !trimmed.contains(['/', '\\', ':', '"', '\''])
                && trimmed.to_ascii_lowercase().ends_with(".exe")
            {
                return Some(trimmed.to_string());
            }
        }
        cursor = tag_end;
    }
    None
}

/// 从 `AppxManifest.xml` 中解析桌面端 GUI 主程序入口（优先匹配 `app/ChatGPT.exe` 或 `app/Codex.exe`）。
pub fn parse_appx_manifest(xml: &str) -> Option<ManifestAppEntry> {
    let mut entries: Vec<ManifestAppEntry> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = xml[cursor..].find("<Application") {
        let start = cursor + rel;
        let after_tag = start + "<Application".len();
        let next_byte = xml.as_bytes().get(after_tag).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            cursor = after_tag;
            continue;
        }
        let open_end_rel = xml[start..].find('>')?;
        let open_end = start + open_end_rel;
        let open_tag = &xml[start..=open_end];
        let self_closing = open_tag.trim_end().ends_with("/>");
        let block_end = if self_closing {
            open_end + 1
        } else if let Some(close_rel) = xml[open_end + 1..].find("</Application>") {
            open_end + 1 + close_rel + "</Application>".len()
        } else {
            open_end + 1
        };
        let block = &xml[start..block_end];
        cursor = block_end;

        let Some(app_id) = extract_xml_attr(open_tag, "Id") else {
            continue;
        };
        let Some(executable) = extract_xml_attr(open_tag, "Executable") else {
            continue;
        };
        let app_id = app_id.trim().to_string();
        let executable = executable.trim().to_string();
        if !is_safe_msix_token(&app_id) || !is_safe_manifest_rel_path(&executable) {
            continue;
        }
        let execution_alias = extract_execution_alias(block);
        entries.push(ManifestAppEntry {
            app_id,
            executable,
            execution_alias,
        });
    }

    entries.into_iter().max_by_key(|entry| {
        let lower = entry.executable.to_ascii_lowercase().replace('\\', "/");
        let in_resources = lower.split('/').any(|seg| seg == "resources");
        let file_name = lower.rsplit('/').next().unwrap_or("");
        let is_gui_name = matches!(file_name, "chatgpt.exe" | "codex.exe");
        let is_app_id = entry.app_id.eq_ignore_ascii_case("app");
        let is_exe = file_name.ends_with(".exe");
        let priority = if is_gui_name && !in_resources {
            4u8
        } else if is_app_id && is_exe && !in_resources {
            3u8
        } else if is_exe && !in_resources {
            2u8
        } else if is_exe {
            1u8
        } else {
            0u8
        };
        (priority, is_app_id, entry.execution_alias.is_some())
    })
}

pub fn escape_ps_single_quoted(value: &str) -> String {
    value.replace('\'', "''")
}

/// 按 Windows CreateProcess 命令行解析规则转义单个参数。
pub fn escape_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// 按 Windows CreateProcess 命令行规则拼接参数列表。
pub fn join_windows_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| escape_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 清洗 PowerShell stderr（含 `-EncodedCommand` 默认输出的 `#< CLIXML` 包装），提取简洁可读的报错摘要。
pub fn summarize_powershell_stderr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let extracted = if trimmed.contains("#< CLIXML") || trimmed.contains("<Objs") {
        let mut error_chunks: Vec<String> = Vec::new();
        let mut fallback_chunks: Vec<String> = Vec::new();
        let mut cursor = 0usize;
        while let Some(rel) = trimmed[cursor..].find("<S ") {
            let start = cursor + rel;
            let Some(open_end_rel) = trimmed[start..].find('>') else {
                break;
            };
            let open_end = start + open_end_rel;
            let open_tag = &trimmed[start..=open_end];
            let Some(close_rel) = trimmed[open_end + 1..].find("</S>") else {
                break;
            };
            let body = &trimmed[open_end + 1..open_end + 1 + close_rel];
            cursor = open_end + 1 + close_rel + "</S>".len();

            let decoded = unescape_xml_attr(body)
                .replace("_x000D__x000A_", "\n")
                .replace("_x000A_", "\n")
                .replace("_x000D_", "\n")
                .replace("_x0009_", " ");
            let is_error = extract_xml_attr(open_tag, "S")
                .is_some_and(|s| s.eq_ignore_ascii_case("error"));
            if is_error {
                error_chunks.push(decoded);
            } else {
                fallback_chunks.push(decoded);
            }
        }
        let joined = if !error_chunks.is_empty() {
            error_chunks.concat()
        } else {
            fallback_chunks.concat()
        };
        if joined.trim().is_empty() {
            trimmed.to_string()
        } else {
            joined
        }
    } else {
        trimmed.to_string()
    };

    let mut lines: Vec<&str> = Vec::new();
    for line in extracted.lines() {
        let clean = line.trim();
        if clean.is_empty() || clean == "#< CLIXML" || clean.starts_with("+ CategoryInfo") || clean.starts_with("+ FullyQualifiedErrorId") {
            continue;
        }
        lines.push(clean);
        if lines.len() >= 2 {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    let summary = lines.join(" ");
    const MAX_CHARS: usize = 240;
    if summary.chars().count() > MAX_CHARS {
        let truncated: String = summary.chars().take(MAX_CHARS).collect();
        Some(format!("{truncated}…"))
    } else {
        Some(summary)
    }
}

pub fn encode_utf16le_base64(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64_STANDARD.encode(bytes)
}

/// 生成在 MSIX 包上下文内执行的内层 PowerShell 启动脚本（由 `-EncodedCommand` 传入）。
pub fn build_desktop_package_inner_script(
    executable: &Path,
    working_dir: &Path,
    args: &[String],
    clear_proxy_envs: bool,
    env_overrides: &[(String, String)],
) -> String {
    let exe_lit = escape_ps_single_quoted(&executable.to_string_lossy());
    let dir_lit = escape_ps_single_quoted(&working_dir.to_string_lossy());
    let joined_args = join_windows_args(args);
    let args_lit = escape_ps_single_quoted(&joined_args);

    let mut script = String::new();
    script.push_str("$ErrorActionPreference = 'Stop'\n");
    script.push_str("$psi = New-Object System.Diagnostics.ProcessStartInfo\n");
    script.push_str(&format!("$psi.FileName = '{exe_lit}'\n"));
    script.push_str(&format!("$psi.WorkingDirectory = '{dir_lit}'\n"));
    if !joined_args.is_empty() {
        script.push_str(&format!("$psi.Arguments = '{args_lit}'\n"));
    }
    script.push_str("$psi.UseShellExecute = $false\n");
    if clear_proxy_envs {
        for key in PROXY_ENV_KEYS {
            script.push_str(&format!(
                "if ($psi.EnvironmentVariables.ContainsKey('{key}')) {{ $psi.EnvironmentVariables.Remove('{key}') }}\n"
            ));
        }
    }
    for (key, value) in env_overrides {
        let k = escape_ps_single_quoted(key);
        let v = escape_ps_single_quoted(value);
        script.push_str(&format!("$psi.EnvironmentVariables['{k}'] = '{v}'\n"));
    }
    script.push_str("[void][System.Diagnostics.Process]::Start($psi)\n");
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_msix_full_name_and_filters_non_codex() {
        let (name, ver, family) =
            parse_msix_package_full_name("OpenAI.Codex_26.1201.5006.0_x64__2p2nqsd0c76g0")
                .expect("should parse OpenAI.Codex");
        assert_eq!(name, "OpenAI.Codex");
        assert_eq!(ver, [26, 1201, 5006, 0]);
        assert_eq!(family, "OpenAI.Codex_2p2nqsd0c76g0");

        let (beta_name, beta_ver, beta_family) =
            parse_msix_package_full_name("OpenAI.CodexBeta_27.1.2.3_arm64__2p2nqsd0c76g0")
                .expect("should parse OpenAI.CodexBeta");
        assert_eq!(beta_name, "OpenAI.CodexBeta");
        assert_eq!(beta_ver, [27, 1, 2, 3]);
        assert_eq!(beta_family, "OpenAI.CodexBeta_2p2nqsd0c76g0");

        assert!(
            parse_msix_package_full_name("Microsoft.WindowsTerminal_1.2.3.4_x64__8wekyb3d8bbwe")
                .is_none()
        );
        assert!(parse_msix_package_full_name("OpenAI.Codex;calc_1.0.0.0_x64__abc").is_none());
    }

    #[test]
    fn parses_appx_manifest_prefers_gui_chatgpt_exe_and_alias() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<Package>
  <Applications>
    <Application Id="CodexChromeNativeHost" Executable="app\resources\plugins\extension-host.exe" EntryPoint="Windows.FullTrustApplication">
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias">
          <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="codex-chrome-native-host.exe" /></uap3:AppExecutionAlias>
        </uap3:Extension>
      </Extensions>
    </Application>
    <Application Id="App" Executable="app/ChatGPT.exe" EntryPoint="Windows.FullTrustApplication">
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias">
          <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="chatgpt-desktop.exe" /></uap3:AppExecutionAlias>
        </uap3:Extension>
      </Extensions>
    </Application>
    <Application Id="CodexCoreCommandRunner" Executable="app/resources/codex-command-runner.exe" EntryPoint="Windows.FullTrustApplication" />
  </Applications>
</Package>"#;
        let parsed = parse_appx_manifest(xml).expect("manifest should parse");
        assert_eq!(parsed.app_id, "App");
        assert_eq!(parsed.executable, "app/ChatGPT.exe");
        assert_eq!(
            parsed.execution_alias.as_deref(),
            Some("chatgpt-desktop.exe")
        );
    }

    #[test]
    fn builds_inner_ps_script_with_proxy_cleanup_and_escaping() {
        let envs = vec![
            ("HTTP_PROXY".to_string(), "http://127.0.0.1:7890".to_string()),
            ("NO_PROXY".to_string(), "localhost,127.0.0.1,::1".to_string()),
        ];
        let script = build_desktop_package_inner_script(
            Path::new(r"C:\Program Files\WindowsApps\OpenAI.Codex\app\ChatGPT.exe"),
            Path::new(r"C:\Program Files\WindowsApps\OpenAI.Codex\app"),
            &[
                "--proxy-server=http://127.0.0.1:7890".to_string(),
                "--proxy-bypass-list=localhost;127.0.0.1;[::1]".to_string(),
            ],
            true,
            &envs,
        );
        assert!(script.contains("$psi.UseShellExecute = $false"));
        assert!(script.contains("EnvironmentVariables.Remove('HTTP_PROXY')"));
        assert!(script.contains("EnvironmentVariables['HTTP_PROXY'] = 'http://127.0.0.1:7890'"));
        assert!(script.contains("--proxy-server=http://127.0.0.1:7890"));
        assert!(!encode_utf16le_base64(&script).is_empty());
    }

    #[test]
    fn parses_appx_manifest_prefers_app_id_over_skydive_regardless_of_order() {
        let app_node = r#"    <Application Id="App" Executable="app/ChatGPT.exe" EntryPoint="Windows.FullTrustApplication">
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias">
          <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="chatgpt-desktop.exe" /></uap3:AppExecutionAlias>
        </uap3:Extension>
      </Extensions>
    </Application>"#;
        let skydive_node = r#"    <Application Id="Skydive" Executable="app/ChatGPT.exe" EntryPoint="Windows.FullTrustApplication">
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias">
          <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="codex-skydive.exe" /></uap3:AppExecutionAlias>
        </uap3:Extension>
      </Extensions>
    </Application>"#;

        let xml_app_first = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><Package><Applications>\n{app_node}\n{skydive_node}\n</Applications></Package>"
        );
        let parsed_first = parse_appx_manifest(&xml_app_first).expect("manifest should parse");
        assert_eq!(parsed_first.app_id, "App");
        assert_eq!(parsed_first.executable, "app/ChatGPT.exe");
        assert_eq!(
            parsed_first.execution_alias.as_deref(),
            Some("chatgpt-desktop.exe")
        );

        let xml_skydive_first = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><Package><Applications>\n{skydive_node}\n{app_node}\n</Applications></Package>"
        );
        let parsed_second = parse_appx_manifest(&xml_skydive_first).expect("manifest should parse");
        assert_eq!(parsed_second.app_id, "App");
        assert_eq!(parsed_second.executable, "app/ChatGPT.exe");
        assert_eq!(
            parsed_second.execution_alias.as_deref(),
            Some("chatgpt-desktop.exe")
        );
    }

    #[test]
    fn joins_windows_args_with_escaping() {
        let joined = join_windows_args(&[
            "--proxy-server=http://127.0.0.1:7890".to_string(),
            r"--user-data-dir=C:\My Folder\Codex".to_string(),
        ]);
        assert_eq!(
            joined,
            r#"--proxy-server=http://127.0.0.1:7890 "--user-data-dir=C:\My Folder\Codex""#
        );
    }

    #[test]
    fn summarizes_powershell_clixml_and_plain_stderr() {
        let clixml = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><S S=\"Error\">Invoke-CommandInDesktopPackage : Access is denied._x000D__x000A_</S><S S=\"Error\">At line:3 char:1_x000D__x000A_</S><S S=\"Error\">+ CategoryInfo : PermissionDenied_x000D__x000A_</S></Objs>";
        let summary = summarize_powershell_stderr(clixml).expect("should extract clixml error");
        assert!(summary.contains("Invoke-CommandInDesktopPackage : Access is denied."));
        assert!(!summary.contains("CLIXML"));
        assert!(!summary.contains("<Objs"));
        assert!(!summary.contains("CategoryInfo"));

        assert_eq!(
            summarize_powershell_stderr("  Access denied\nline 2\nline 3  ").as_deref(),
            Some("Access denied line 2")
        );
        assert!(summarize_powershell_stderr("   \n  ").is_none());
    }
}
