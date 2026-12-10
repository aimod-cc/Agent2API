//! 定时签到计划的目标标识：支持每日签到（`<provider>`）与限时活动（`campaign:<provider>`）。
//!
//! ── 兼容性设计 ──────────────────────────────────────────────
//! 存量配置里的 `providers` / `providerTimes` / `accountPlan` 全是裸 `<provider>` 和裸
//! `<account_id>`。每日签到继续沿用裸标识，限时活动使用 `campaign:` 前缀，确保：
//!   1. 老配置零迁移，已有计划不会被自动改写或意外勾选活动；
//!   2. 同一提供商同时有每日签到与限时活动时，窗口、逐账号计划、重试与补签完全隔离；
//!   3. 卸载/停用插件时，已保存的 `campaign:<provider>` 范围仍能原样保留。

pub const CAMPAIGN_PREFIX: &str = "campaign:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetKind {
    Daily,
    Campaign,
}

impl TargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Campaign => "campaign",
        }
    }
}

/// 解析计划目标键：`<provider>` → `(Daily, provider)`，`campaign:<provider>` → `(Campaign, provider)`。
pub fn parse(target: &str) -> (TargetKind, &str) {
    match target.strip_prefix(CAMPAIGN_PREFIX) {
        Some(provider) => (TargetKind::Campaign, provider),
        None => (TargetKind::Daily, target),
    }
}

/// 剥离前缀后的真实 provider id（用于查插件状态、账号归属、日志和图标）。
pub fn provider_id(target: &str) -> &str {
    parse(target).1
}

pub fn kind_of(target: &str) -> TargetKind {
    parse(target).0
}

pub fn is_campaign(target: &str) -> bool {
    kind_of(target) == TargetKind::Campaign
}

pub fn campaign_key(provider: &str) -> String {
    format!("{CAMPAIGN_PREFIX}{provider}")
}

/// 逐账号排程与重试记账的唯一键：每日签到用裸 `account_id` 保持存量兼容，
/// 限时活动加 `campaign:` 前缀避免与同一账号的每日签到互相覆盖。
pub fn plan_entry_key(target: &str, account_id: &str) -> String {
    match kind_of(target) {
        TargetKind::Daily => account_id.to_string(),
        TargetKind::Campaign => format!("{CAMPAIGN_PREFIX}{account_id}"),
    }
}

/// 解析 `accountPlan.accounts` / `retryAccounts` 的键。
pub fn parse_plan_entry_key(key: &str) -> (TargetKind, &str) {
    parse(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_daily_and_campaign_targets() {
        assert_eq!(parse("qoder"), (TargetKind::Daily, "qoder"));
        assert_eq!(parse("campaign:qoder"), (TargetKind::Campaign, "qoder"));
        assert_eq!(provider_id("campaign:doubaowork"), "doubaowork");
        assert_eq!(campaign_key("qoder"), "campaign:qoder");
        assert!(!is_campaign("qoder"));
        assert!(is_campaign("campaign:qoder"));
    }

    #[test]
    fn separates_plan_keys_for_same_account() {
        let daily = plan_entry_key("qoder", "acc-1");
        let campaign = plan_entry_key("campaign:qoder", "acc-1");
        assert_eq!(daily, "acc-1");
        assert_eq!(campaign, "campaign:acc-1");
        assert_ne!(daily, campaign);
        assert_eq!(parse_plan_entry_key(&daily), (TargetKind::Daily, "acc-1"));
        assert_eq!(
            parse_plan_entry_key(&campaign),
            (TargetKind::Campaign, "acc-1")
        );
    }
}
