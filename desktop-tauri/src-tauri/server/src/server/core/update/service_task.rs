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
            updated_at: 2,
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
}
