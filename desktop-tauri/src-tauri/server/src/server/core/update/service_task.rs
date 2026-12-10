use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceUpdateTask {
    pub id: String,
    pub version: String,
    pub phase: String,
    pub started_at: i64,
    pub updated_at: i64,
    pub error: Option<String>,
}

/// 服务一键升级完成后的短时提示窗口（毫秒）。超过该窗口且目标版本已运行后，
/// `status()` 不再继续返回历史 `completed` 任务，界面自然回归「已是最新」。
pub const COMPLETED_DISPLAY_TTL_MS: i64 = 5 * 60_000;

impl ServiceUpdateTask {
    pub fn active(&self) -> bool {
        matches!(self.phase.as_str(), "downloading" | "verifying" | "installing" | "restarting")
    }

    /// 当失败任务的目标版本已经实打实运行在当前服务上（或当前版本更高）时，
    /// 不再把这条过时的失败记录当成当前故障展示。
    pub(super) fn obsolete_failure(&self, current_version: &str) -> bool {
        self.phase == "failed"
            && matches!(super::compare_versions(current_version, &self.version), Some(0 | 1))
    }

    /// 过时任务判定（同时涵盖已恢复的失败任务与已完成超过短时提示窗口的升级任务）：
    /// - 失败任务：当前版本已 >= 目标版本；
    /// - 已完成任务：当前版本高于目标版本（说明之后又升级过），或当前版本等于目标版本且完成已超过短时提示窗口。
    pub(super) fn obsolete(&self, current_version: &str, now_ms: i64) -> bool {
        if self.obsolete_failure(current_version) {
            return true;
        }
        if self.phase == "completed" {
            match super::compare_versions(current_version, &self.version) {
                Some(1) => return true,
                Some(0) => {
                    return self.updated_at <= 0
                        || now_ms.saturating_sub(self.updated_at) > COMPLETED_DISPLAY_TTL_MS;
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn set_phase(&mut self, phase: &str, error: Option<String>) {
        self.phase = phase.to_string();
        self.error = error;
        self.updated_at = crate::server::logging::now_ms();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(phase: &str, version: &str) -> ServiceUpdateTask {
        ServiceUpdateTask {
            id: "1-abc".to_string(),
            version: version.to_string(),
            phase: phase.to_string(),
            started_at: 1,
            updated_at: 100_000,
            error: (phase == "failed").then(|| "timeout".to_string()),
        }
    }

    #[test]
    fn obsolete_failure_hides_failed_task_once_target_version_is_running() {
        let failed = sample("failed", "3.6.3");
        assert!(failed.obsolete_failure("3.6.3"));
        assert!(failed.obsolete_failure("v3.6.3"));
        assert!(failed.obsolete_failure("3.6.4"));
        assert!(!failed.obsolete_failure("3.6.2"));
        assert!(!sample("completed", "3.6.3").obsolete_failure("3.6.3"));
        assert!(!sample("restarting", "3.6.3").obsolete_failure("3.6.3"));
    }

    #[test]
    fn obsolete_expires_completed_task_after_ttl_or_newer_version() {
        let completed = sample("completed", "3.6.6");
        // 刚完成时（5 分钟内）保留短时提示
        assert!(!completed.obsolete("3.6.6", 100_000 + COMPLETED_DISPLAY_TTL_MS));
        // 超过 5 分钟后过期，不再遮挡「已是最新」
        assert!(completed.obsolete("3.6.6", 100_000 + COMPLETED_DISPLAY_TTL_MS + 1));
        assert!(completed.obsolete("v3.6.6", 100_000 + COMPLETED_DISPLAY_TTL_MS + 1));
        // 当前版本已高于该历史任务，立即过期
        assert!(completed.obsolete("3.6.7", 100_001));
        // 目标版本未能生效（当前仍低于目标版本）时不隐藏，便于用户排障
        assert!(!completed.obsolete("3.6.5", 100_000 + COMPLETED_DISPLAY_TTL_MS + 10_000));
        // 进行中的任务永不按完成 TTL 隐藏
        assert!(!sample("restarting", "3.6.6").obsolete("3.6.6", 100_000 + COMPLETED_DISPLAY_TTL_MS + 10_000));
    }
}
