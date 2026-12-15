//! 桌面端运行标记：用于在下一次启动时检测“上次是否异常退出”（issue #463）。
//!
//! ── 为什么需要它 ────────────────────────────────────────────
//! Windows 内存耗尽（OOM）引发的底层 `handle_alloc_error` 会直接触发
//! `FAST_FAIL_FATAL_APP_EXIT`（`0xC0000409`），既不走 `panic` 钩子也没有机会写日志。
//! 通过「启动时落标记、正常退出/重启时清标记」的轻量机制，哪怕进程无声消失，
//! 下次启动也能明确感知上次非正常退出，并写入日志、提示用户排查。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// 只有本进程实际登记过运行标记后，退出时才允许清理，避免重复实例或启动早期退出误删正在运行实例的标记。
static SESSION_OWNED: AtomicBool = AtomicBool::new(false);

/// 标记文件名，落在配置目录根下（与 `desktop-settings.json` 同级）。
const MARKER_FILENAME: &str = "desktop-running.json";

/// Windows 安装器在覆盖安装完成时写入安装目录的时间戳文件名（见 `nsis-hooks.nsh`）。
/// 用于识别「旧进程是被安装程序强行关闭而非程序崩溃」的场景，避免升级后首次启动误报。
const INSTALL_STAMP_FILENAME: &str = ".last-install";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionMarker {
    pub pid: u32,
    pub version: String,
    pub started_at: String,
    /// 记录本会话启动时安装目录 `.last-install` 的指纹；用于区分「安装前旧进程」与「安装后新进程」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_stamp: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviousUncleanExit {
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub started_at: Option<String>,
}

impl PreviousUncleanExit {
    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(version) = self.version.as_deref().filter(|v| !v.is_empty()) {
            parts.push(format!("版本 {version}"));
        }
        if let Some(started_at) = self.started_at.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("启动于 {started_at}"));
        }
        if let Some(pid) = self.pid {
            parts.push(format!("PID {pid}"));
        }
        if parts.is_empty() {
            "未知会话".to_string()
        } else {
            parts.join("，")
        }
    }
}

fn marker_path() -> PathBuf {
    agent2api_server::paths::config_dir().join(MARKER_FILENAME)
}

fn install_stamp_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(INSTALL_STAMP_FILENAME)))
}

struct InstallStampInfo {
    fingerprint: String,
    modified: std::time::SystemTime,
}

fn read_install_stamp(install_stamp: Option<&Path>) -> Option<InstallStampInfo> {
    let stamp_path = install_stamp?;
    let meta = std::fs::metadata(stamp_path).ok()?;
    let modified = meta.modified().ok()?;
    let nanos = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(InstallStampInfo {
        fingerprint: format!("{nanos}:{}", meta.len()),
        modified,
    })
}

fn was_superseded_by_install(
    marker: &Path,
    previous_stamp: Option<&str>,
    current_stamp: Option<&InstallStampInfo>,
) -> bool {
    let Some(stamp) = current_stamp else {
        return false;
    };
    // 如果旧会话本身已经带有当前这一次安装的印记，说明它是安装完成之后启动并崩溃的，绝不能忽略。
    if previous_stamp == Some(stamp.fingerprint.as_str()) {
        return false;
    }
    let Ok(marker_mtime) = std::fs::metadata(marker).and_then(|meta| meta.modified()) else {
        return false;
    };
    marker_mtime <= stamp.modified
}

fn current_timestamp_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

/// 在启动阶段登记本次运行会话：
/// - 若上一次的标记文件仍然存在，返回 `Some(PreviousUncleanExit)`；
/// - 随后覆盖写入当前进程的标记文件。
///
/// 读写失败一律静默降级，绝不阻断启动或 panic。
pub(crate) fn begin_session(version: &str) -> Option<PreviousUncleanExit> {
    let stamp = install_stamp_path();
    let previous = begin_session_at(
        &marker_path(),
        stamp.as_deref(),
        std::process::id(),
        version,
        &current_timestamp_utc(),
    );
    SESSION_OWNED.store(true, Ordering::SeqCst);
    previous
}

/// 正常退出或正常重启前清理本次运行标记。
/// 幂等且仅清理本进程持有的标记，不会误删其他运行中实例的标记文件。
pub(crate) fn clear_session() {
    if SESSION_OWNED.swap(false, Ordering::SeqCst) {
        clear_session_for_pid_at(&marker_path(), std::process::id());
    }
}

fn begin_session_at(
    path: &Path,
    install_stamp: Option<&Path>,
    pid: u32,
    version: &str,
    started_at: &str,
) -> Option<PreviousUncleanExit> {
    let current_stamp = read_install_stamp(install_stamp);
    let (previous, previous_stamp) = read_existing_marker(path);
    let previous = if previous.is_some()
        && was_superseded_by_install(path, previous_stamp.as_deref(), current_stamp.as_ref())
    {
        None
    } else {
        previous
    };
    let current = SessionMarker {
        pid,
        version: version.to_string(),
        started_at: started_at.to_string(),
        install_stamp: current_stamp.map(|stamp| stamp.fingerprint),
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&current) {
        let _ = std::fs::write(path, bytes);
    }
    previous
}

fn clear_session_at(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn clear_session_for_pid_at(path: &Path, pid: u32) {
    if let Ok(content) = std::fs::read_to_string(path) {
        if let Ok(marker) = serde_json::from_str::<SessionMarker>(&content) {
            if marker.pid != pid {
                return;
            }
        }
    }
    clear_session_at(path);
}

fn read_existing_marker(path: &Path) -> (Option<PreviousUncleanExit>, Option<String>) {
    if !path.exists() {
        return (None, None);
    }
    match std::fs::read_to_string(path) {
        Ok(content) => match serde_json::from_str::<SessionMarker>(&content) {
            Ok(marker) => (
                Some(PreviousUncleanExit {
                    pid: Some(marker.pid),
                    version: Some(marker.version),
                    started_at: Some(marker.started_at),
                }),
                marker.install_stamp,
            ),
            // 标记文件存在但内容损坏：仍视为上次非正常退出，不丢掉告警信号。
            Err(_) => (
                Some(PreviousUncleanExit {
                    pid: None,
                    version: None,
                    started_at: None,
                }),
                None,
            ),
        },
        Err(_) => (
            Some(PreviousUncleanExit {
                pid: None,
                version: None,
                started_at: None,
            }),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_marker(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("agent2api-crash-marker-test-{}-{name}", std::process::id()))
            .join(MARKER_FILENAME)
    }

    #[test]
    fn first_start_has_no_previous_unclean_exit() {
        let path = temp_marker("first");
        clear_session_at(&path);

        let previous = begin_session_at(&path, None, 1001, "3.6.2", "2026-12-12 05:00:00 UTC");
        assert!(previous.is_none());
        assert!(path.exists());

        clear_session_at(&path);
        assert!(!path.exists());
    }

    #[test]
    fn clean_exit_then_restart_is_not_flagged() {
        let path = temp_marker("clean");
        clear_session_at(&path);

        assert!(begin_session_at(&path, None, 1001, "3.6.2", "2026-12-12 05:00:00 UTC").is_none());
        clear_session_at(&path);

        let second = begin_session_at(&path, None, 1002, "3.6.2", "2026-12-12 05:10:00 UTC");
        assert!(second.is_none());

        clear_session_at(&path);
    }

    #[test]
    fn unclean_exit_is_detected_on_next_start() {
        let path = temp_marker("unclean");
        clear_session_at(&path);

        assert!(begin_session_at(&path, None, 2001, "3.6.2", "2026-12-12 05:00:00 UTC").is_none());
        // 模拟崩溃：不调用 clear_session_at，直接再次启动
        let detected = begin_session_at(&path, None, 2002, "3.6.3", "2026-12-12 05:20:00 UTC")
            .expect("应当检测到上次未清理的运行标记");
        assert_eq!(detected.pid, Some(2001));
        assert_eq!(detected.version.as_deref(), Some("3.6.2"));
        assert_eq!(detected.started_at.as_deref(), Some("2026-12-12 05:00:00 UTC"));
        assert!(detected.summary().contains("3.6.2"));

        clear_session_at(&path);
    }

    #[test]
    fn corrupted_marker_file_still_reports_unclean_exit() {
        let path = temp_marker("corrupt");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, "{broken json").expect("写入测试标记文件");

        let detected = begin_session_at(&path, None, 3001, "3.6.3", "2026-12-12 05:30:00 UTC")
            .expect("损坏的残留标记仍应触发异常退出提示");
        assert_eq!(detected.pid, None);
        assert_eq!(detected.summary(), "未知会话");

        clear_session_at(&path);
    }

    #[test]
    fn marker_predating_install_stamp_is_suppressed_while_post_install_crash_still_reports() {
        let path = temp_marker("install");
        let stamp = path.parent().unwrap().join(INSTALL_STAMP_FILENAME);
        clear_session_at(&path);
        let _ = std::fs::remove_file(&stamp);

        // 旧进程启动落盘
        assert!(begin_session_at(&path, Some(&stamp), 4001, "3.6.8", "2026-12-12 05:47:45 UTC").is_none());
        // 等待少量时间以确保文件系统时间戳递增，模拟随后安装器覆盖安装
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&stamp, "installed\r\n").expect("写入安装时间戳");

        // 覆盖安装后首次启动：旧标记早于安装时间戳，不误报
        assert!(begin_session_at(&path, Some(&stamp), 4002, "3.6.8", "2026-12-12 06:06:02 UTC").is_none());

        // 再次不清理直接重启（模拟安装后真正发生崩溃）：标记晚于安装时间戳，必须正常告警
        std::thread::sleep(std::time::Duration::from_millis(25));
        let detected = begin_session_at(&path, Some(&stamp), 4003, "3.6.8", "2026-12-12 06:10:00 UTC")
            .expect("安装之后发生的真实崩溃必须被正常检测");
        assert_eq!(detected.pid, Some(4002));

        clear_session_at(&path);
        let _ = std::fs::remove_file(&stamp);
    }

    #[test]
    fn clear_session_for_pid_only_removes_matching_process_marker() {
        let path = temp_marker("pid-guard");
        clear_session_at(&path);

        assert!(begin_session_at(&path, None, 5001, "3.6.10", "2026-12-14 10:00:00 UTC").is_none());
        // 不同 PID 退出时不得误删当前运行中实例的标记
        clear_session_for_pid_at(&path, 5002);
        assert!(path.exists());

        // 匹配本进程 PID 时正常删除
        clear_session_for_pid_at(&path, 5001);
        assert!(!path.exists());
    }
}
