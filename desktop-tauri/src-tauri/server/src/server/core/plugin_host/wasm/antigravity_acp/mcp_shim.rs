//! Antigravity ACP 本地 MCP 桥接启动垫片与自派发识别。
//!
//! 背景（Issue #1153）：
//! 官方 `agy acp --ide-mcp-port <port>` 会按 `PATH` 启动 `nc 127.0.0.1 <port>`。
//! Windows 下若仅提供 `.cmd` 批处理脚本，会隐式经 `cmd.exe /c`（无 `/d`）执行：
//! 1. 主程序路径含中文/非 ASCII 字符时，UTF-8 写入的 `.cmd` 在中文系统默认代码页（CP936）下会报找不到路径；
//! 2. 用户机器若配置了 `Command Processor\AutoRun`（如 `chcp 65001`、Clink、Conda 等），会在 `@echo off` 之前向 stdout
//!    打印非 JSON 文本，污染 MCP stdio 流导致 `agy` 断开连接并永远不发 `tools/list`。
//!
//! 因此 Windows 下优先为当前主程序准备按版本指纹隔离的原生 `nc.exe`（同盘硬链接零额外空间，跨盘原子复制），
//! 启动入口在 `main()` 最开头识别 `nc.exe` + 桥接环境变量后直接进入 stdio 桥接模式，彻底绕过 `cmd.exe`；
//! 仅在无法创建 `.exe` 时回退到通过 `%A2A_AGY_MCP_BIN%` 传参的 `nc.cmd`。

use std::path::{Path, PathBuf};

use agent2api_provider_protocol as proto;
#[cfg(windows)]
use sha2::{Digest, Sha256};

use super::mcp::{ENV_MCP_PORT, ENV_MCP_TOKEN, INTERNAL_BRIDGE_ARG};

#[cfg(any(windows, test))]
pub(super) const ENV_MCP_BIN: &str = "A2A_AGY_MCP_BIN";

#[derive(Clone, Debug)]
pub(super) struct ShimSetup {
    pub dir: PathBuf,
    pub mode: &'static str,
    #[cfg(windows)]
    pub exe_path: String,
}

/// 剥离 Windows `\\?\` / `\\?\UNC\` 扩展路径前缀，避免批处理或外部工具无法识别。
pub(super) fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(strip_windows_verbatim_str(&path.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

#[cfg(any(windows, test))]
fn strip_windows_verbatim_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

pub(super) fn valid_bridge_env(port: Option<&str>, token: Option<&str>) -> bool {
    let port_ok = port
        .and_then(|v| v.trim().parse::<u16>().ok())
        .is_some_and(|p| p > 0);
    let token_ok = token.is_some_and(|t| {
        !t.is_empty() && t.len() <= 256 && !t.chars().any(char::is_control)
    });
    port_ok && token_ok
}

fn is_nc_shim_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let file_name = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = file_name
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    stem.eq_ignore_ascii_case("nc")
}

fn should_run_mcp_stdio_bridge_with(
    arg0: Option<&Path>,
    current_exe: Option<&Path>,
    arg1: Option<&str>,
    port: Option<&str>,
    token: Option<&str>,
    allow_nc_self_dispatch: bool,
) -> bool {
    if arg1 == Some(INTERNAL_BRIDGE_ARG) {
        return true;
    }
    if allow_nc_self_dispatch
        && valid_bridge_env(port, token)
        && (arg0.is_some_and(is_nc_shim_path) || current_exe.is_some_and(is_nc_shim_path))
    {
        return true;
    }
    false
}

/// 由 `agent2api-server` 与桌面端入口在 `main()` 最开头调用：
/// 同时识别显式 `--internal-agy-mcp-bridge` 参数与 Windows 原生 `nc.exe` 自派发调用。
pub fn should_run_mcp_stdio_bridge() -> bool {
    let mut args = std::env::args_os();
    let arg0 = args.next().map(PathBuf::from);
    let arg1 = args.next();
    let arg1_str = arg1.as_deref().and_then(|s| s.to_str());
    let port = std::env::var(ENV_MCP_PORT).ok();
    let token = std::env::var(ENV_MCP_TOKEN).ok();
    let current_exe = if cfg!(windows) {
        std::env::current_exe().ok()
    } else {
        None
    };
    should_run_mcp_stdio_bridge_with(
        arg0.as_deref(),
        current_exe.as_deref(),
        arg1_str,
        port.as_deref(),
        token.as_deref(),
        cfg!(windows),
    )
}

#[cfg(any(windows, test))]
pub(super) fn build_windows_cmd_fallback() -> String {
    format!(
        "@echo off\r\nsetlocal DisableDelayedExpansion\r\n\"%{ENV_MCP_BIN}%\" {INTERNAL_BRIDGE_ARG}\r\n"
    )
}

pub(super) fn ensure_shim_dir() -> Result<ShimSetup, proto::WireError> {
    let exe = std::env::current_exe().map_err(|_| {
        proto::WireError::with_code("无法定位当前主程序可执行文件", "internal")
    })?;
    let bin_root = super::profile::runtime_root().join("bin");
    ensure_shim_dir_in(&bin_root, &exe)
}

fn ensure_shim_dir_in(bin_root: &Path, raw_exe: &Path) -> Result<ShimSetup, proto::WireError> {
    let exe = strip_windows_verbatim_prefix(raw_exe);
    let exe_str = exe.to_string_lossy().to_string();
    if exe_str.is_empty()
        || exe_str.contains('\0')
        || exe_str.contains('\r')
        || exe_str.contains('\n')
    {
        return Err(proto::WireError::with_code("主程序路径包含非法字符", "internal"));
    }
    super::profile::ensure_private_dir(bin_root)?;

    #[cfg(windows)]
    {
        ensure_windows_shim(bin_root, &exe, exe_str)
    }

    #[cfg(not(windows))]
    {
        ensure_posix_shim(bin_root, exe_str)
    }
}

#[cfg(windows)]
fn ensure_windows_shim(
    bin_root: &Path,
    exe: &Path,
    exe_str: String,
) -> Result<ShimSetup, proto::WireError> {
    let meta = std::fs::metadata(exe).map_err(|_| {
        proto::WireError::with_code("无法读取当前主程序可执行文件信息", "internal")
    })?;
    let exe_len = meta.len();
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    let mut hasher = Sha256::new();
    hasher.update(exe_str.as_bytes());
    hasher.update(b"\0");
    hasher.update(exe_len.to_le_bytes());
    hasher.update(modified_nanos.to_le_bytes());
    let fp = format!("{:x}", hasher.finalize());
    let dir_name = format!("v-{}", &fp[..16]);
    let version_dir = bin_root.join(&dir_name);
    super::profile::ensure_private_dir(&version_dir)?;

    prune_stale_windows_shims(bin_root, &dir_name);
    prune_temp_files(&version_dir);

    let nc_exe = version_dir.join("nc.exe");
    let nc_cmd = version_dir.join("nc.cmd");
    if is_valid_native_shim(&nc_exe, exe_len) {
        let _ = std::fs::remove_file(&nc_cmd);
        return Ok(ShimSetup {
            dir: version_dir,
            mode: "native_exe",
            exe_path: exe_str,
        });
    }

    match materialize_windows_native_exe(exe, &version_dir, &nc_exe, exe_len) {
        Ok(()) => {
            let _ = std::fs::remove_file(&nc_cmd);
            Ok(ShimSetup {
                dir: version_dir,
                mode: "native_exe",
                exe_path: exe_str,
            })
        }
        Err(reason) => {
            crate::server::logging::log_with_level(
                "[AntigravityACP]",
                &format!(
                    "准备 Windows 原生 MCP 桥接垫片 nc.exe 失败，回退至环境变量模式 nc.cmd（reason={}）",
                    reason
                ),
                "warn",
            );
            let content = build_windows_cmd_fallback();
            std::fs::write(&nc_cmd, content).map_err(|_| {
                proto::WireError::with_code("无法创建本地 MCP 桥接启动垫片", "internal")
            })?;
            Ok(ShimSetup {
                dir: version_dir,
                mode: "cmd_fallback",
                exe_path: exe_str,
            })
        }
    }
}

#[cfg(windows)]
fn is_valid_native_shim(path: &Path, expected_len: u64) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() == expected_len)
        .unwrap_or(false)
}

#[cfg(windows)]
fn materialize_windows_native_exe(
    exe: &Path,
    version_dir: &Path,
    nc_exe: &Path,
    exe_len: u64,
) -> Result<(), String> {
    let tmp = version_dir.join(format!(
        ".nc.{}.{}.tmp",
        std::process::id(),
        super::binary::random_hex(6)
    ));
    let stage_res = std::fs::hard_link(exe, &tmp)
        .or_else(|_| std::fs::copy(exe, &tmp).map(|_| ()));
    if let Err(err) = stage_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    match std::fs::rename(&tmp, nc_exe) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            if is_valid_native_shim(nc_exe, exe_len) {
                Ok(())
            } else {
                Err(err.to_string())
            }
        }
    }
}

#[cfg(windows)]
fn prune_stale_windows_shims(bin_root: &Path, keep_dir_name: &str) {
    let _ = std::fs::remove_file(bin_root.join("nc.cmd"));
    let Ok(entries) = std::fs::read_dir(bin_root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with("v-") && name_str != keep_dir_name {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(windows)]
fn prune_temp_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            if name.starts_with(".nc.") && name.ends_with(".tmp") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(not(windows))]
fn ensure_posix_shim(bin_root: &Path, exe_str: String) -> Result<ShimSetup, proto::WireError> {
    use std::os::unix::fs::PermissionsExt;
    let quoted = exe_str.replace('\'', "'\\''");
    let content = format!("#!/bin/sh\nexec '{quoted}' {INTERNAL_BRIDGE_ARG}\n");
    let target = bin_root.join("nc");
    let tmp = bin_root.join(format!(
        ".nc.{}.{}.tmp",
        std::process::id(),
        super::binary::random_hex(6)
    ));
    std::fs::write(&tmp, content).map_err(|_| {
        proto::WireError::with_code("无法创建本地 MCP 桥接启动垫片", "internal")
    })?;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700));
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err(proto::WireError::with_code("无法原子更新本地 MCP 桥接启动垫片", "internal"));
    }
    Ok(ShimSetup {
        dir: bin_root.to_path_buf(),
        mode: "posix_sh",
    })
}

/// Windows 下确保 `PATHEXT` 同时包含 `.EXE`（在 `.CMD` 之前）与 `.CMD`。
#[cfg(any(windows, test))]
pub(super) fn ensure_windows_pathext(raw: Option<&str>) -> String {
    let mut pathext = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .to_string();
    if !pathext
        .split(';')
        .any(|ext| ext.trim().eq_ignore_ascii_case(".EXE"))
    {
        pathext = format!(".EXE;{pathext}");
    }
    if !pathext
        .split(';')
        .any(|ext| ext.trim().eq_ignore_ascii_case(".CMD"))
    {
        pathext = format!("{pathext};.CMD");
    }
    pathext
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\C:\Users\张三\agent2api.exe"),
            r"C:\Users\张三\agent2api.exe"
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\UNC\server\share\agent2api.exe"),
            r"\\server\share\agent2api.exe"
        );
        assert_eq!(
            strip_windows_verbatim_str(r"D:\Tools\agent2api.exe"),
            r"D:\Tools\agent2api.exe"
        );
    }

    #[test]
    fn recognizes_explicit_flag_and_windows_nc_self_dispatch() {
        // 显式参数跨平台一律放行
        assert!(should_run_mcp_stdio_bridge_with(
            Some(Path::new("agent2api")),
            None,
            Some(INTERNAL_BRIDGE_ARG),
            None,
            None,
            false,
        ));
        // Windows 原生 nc.exe 仅在同时持有合法端口与令牌时触发
        assert!(should_run_mcp_stdio_bridge_with(
            Some(Path::new(r"C:\Users\张三\.agent2api\runtime\antigravity-acp\bin\v-1234\nc.exe")),
            None,
            Some("127.0.0.1"),
            Some("8864"),
            Some("deadbeef"),
            true,
        ));
        assert!(should_run_mcp_stdio_bridge_with(
            Some(Path::new("NC")),
            None,
            Some("127.0.0.1"),
            Some("8864"),
            Some("deadbeef"),
            true,
        ));
        // 缺少环境变量或非 nc 进程绝不误触发
        assert!(!should_run_mcp_stdio_bridge_with(
            Some(Path::new("nc.exe")),
            None,
            Some("127.0.0.1"),
            None,
            Some("deadbeef"),
            true,
        ));
        assert!(!should_run_mcp_stdio_bridge_with(
            Some(Path::new("agent2api.exe")),
            Some(Path::new("agent2api.exe")),
            Some("127.0.0.1"),
            Some("8864"),
            Some("deadbeef"),
            true,
        ));
        // 非 Windows 平台不启用 nc 名称自派发
        assert!(!should_run_mcp_stdio_bridge_with(
            Some(Path::new("/tmp/nc")),
            None,
            Some("127.0.0.1"),
            Some("8864"),
            Some("deadbeef"),
            false,
        ));
    }

    #[test]
    fn windows_cmd_fallback_uses_env_var_without_embedding_path() {
        let cmd = build_windows_cmd_fallback();
        assert!(cmd.contains("\"%A2A_AGY_MCP_BIN%\" --internal-agy-mcp-bridge"));
        assert!(cmd.contains("DisableDelayedExpansion"));
    }

    #[test]
    fn windows_pathext_includes_exe_and_cmd() {
        assert_eq!(ensure_windows_pathext(None), ".COM;.EXE;.BAT;.CMD");
        assert_eq!(ensure_windows_pathext(Some(".BAT")), ".EXE;.BAT;.CMD");
        assert_eq!(ensure_windows_pathext(Some(".COM;.EXE")), ".COM;.EXE;.CMD");
        assert_eq!(ensure_windows_pathext(Some(".COM;.CMD")), ".EXE;.COM;.CMD");
    }

    #[test]
    fn materializes_shim_in_isolated_temp_dir_and_prunes_old_versions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_root = tmp.path().join("bin");
        let fake_exe_dir = tmp.path().join("中文路径 Dir");
        std::fs::create_dir_all(&fake_exe_dir).expect("create unicode dir");
        let fake_exe = fake_exe_dir.join(if cfg!(windows) {
            "agent2api.exe"
        } else {
            "agent2api"
        });
        std::fs::write(&fake_exe, b"fake-binary-bytes-12345").expect("write fake exe");

        // 模拟遗留旧目录与旧 nc.cmd
        let stale_dir = bin_root.join("v-0000000000000000");
        std::fs::create_dir_all(&stale_dir).expect("create stale dir");
        std::fs::write(bin_root.join("nc.cmd"), b"old").expect("write legacy nc.cmd");

        let setup = ensure_shim_dir_in(&bin_root, &fake_exe).expect("prepare shim");
        #[cfg(windows)]
        {
            assert_eq!(setup.mode, "native_exe");
            assert!(setup.dir.join("nc.exe").is_file());
            assert!(!setup.dir.join("nc.cmd").exists());
            assert!(!bin_root.join("nc.cmd").exists());
            assert!(!stale_dir.exists());
            // 二次调用应直接复用同一版本目录
            let setup2 = ensure_shim_dir_in(&bin_root, &fake_exe).expect("reuse shim");
            assert_eq!(setup.dir, setup2.dir);
            assert_eq!(setup2.mode, "native_exe");
        }
        #[cfg(not(windows))]
        {
            let _ = &stale_dir;
            assert_eq!(setup.mode, "posix_sh");
            let content = std::fs::read_to_string(setup.dir.join("nc")).expect("read nc");
            assert!(content.contains("中文路径 Dir/agent2api"));
            assert!(content.contains(INTERNAL_BRIDGE_ARG));
        }
    }
}
