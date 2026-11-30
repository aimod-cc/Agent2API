//! 路由并发请求策略持久化与校验（配置键 `routingParallelPolicy`）。
//!
//! 并发请求只在总开关开启且命中模型 / 自定义路由组白名单时生效，
//! 避免默认全开造成多倍额度与请求次数消耗。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::server::errors::GatewayError;

pub const KEY_PARALLEL_POLICY: &str = "routingParallelPolicy";

pub const MIN_CONCURRENCY: u64 = 2;
pub const MAX_CONCURRENCY: u64 = 10;
pub const MAX_REFILL_ATTEMPTS: u64 = 20;
pub const MAX_REFILL_INTERVAL_SECONDS: u64 = 30;
pub const MIN_HEDGE_DELAY_SECONDS: u64 = 1;
pub const MAX_HEDGE_DELAY_SECONDS: u64 = 30;
pub const MAX_TARGETS: usize = 500;

/// 并发请求的候选分布策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParallelSpreadMode {
    /// 严格按当前路由排序依次取前 N 个可用候选（默认）。
    #[default]
    QueueOrder,
    /// 优先挑选不同提供商并发；提供商不足时再用同提供商其他账号补齐。
    PreferCrossProvider,
    /// 仅挑不同提供商并发；每路来自不同提供商，不足时自然收窄窗口。
    CrossProviderOnly,
}

impl ParallelSpreadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QueueOrder => "queue_order",
            Self::PreferCrossProvider => "prefer_cross_provider",
            Self::CrossProviderOnly => "cross_provider_only",
        }
    }
}

/// 并发请求的发起时机。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParallelTriggerMode {
    /// 请求到达立即同时发起多路。
    #[default]
    Immediate,
    /// 先发 1 路，超过首字等待阈值仍未响应时再并发补发其余路。
    Hedged,
}

impl ParallelTriggerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Hedged => "hedged",
        }
    }
}

/// 单个模型或路由组的独立并发覆盖参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParallelOverride {
    pub concurrency: u64,
    pub refill_attempts: u64,
    #[serde(default)]
    pub trigger_mode: ParallelTriggerMode,
    #[serde(default = "default_hedge_delay_seconds")]
    pub hedge_delay_seconds: u64,
}

impl ParallelOverride {
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_CONCURRENCY..=MAX_CONCURRENCY).contains(&self.concurrency) {
            return Err(format!("同时发起路数需在 {MIN_CONCURRENCY} 到 {MAX_CONCURRENCY} 之间"));
        }
        if self.refill_attempts > MAX_REFILL_ATTEMPTS {
            return Err(format!("失败补位次数不能超过 {MAX_REFILL_ATTEMPTS} 次"));
        }
        if !(MIN_HEDGE_DELAY_SECONDS..=MAX_HEDGE_DELAY_SECONDS).contains(&self.hedge_delay_seconds) {
            return Err(format!(
                "首字等待阈值需在 {MIN_HEDGE_DELAY_SECONDS} 到 {MAX_HEDGE_DELAY_SECONDS} 秒之间"
            ));
        }
        Ok(())
    }
}

fn default_concurrency() -> u64 { 2 }
fn default_refill_attempts() -> u64 { 4 }
fn default_hedge_delay_seconds() -> u64 { 3 }
fn default_bypass_sticky() -> bool { true }

/// 路由并发请求全局设置。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParallelSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_concurrency")]
    pub concurrency: u64,
    #[serde(default = "default_refill_attempts")]
    pub refill_attempts: u64,
    #[serde(default)]
    pub refill_interval_seconds: u64,
    #[serde(default)]
    pub spread_mode: ParallelSpreadMode,
    #[serde(default)]
    pub trigger_mode: ParallelTriggerMode,
    #[serde(default = "default_hedge_delay_seconds")]
    pub hedge_delay_seconds: u64,
    #[serde(default = "default_bypass_sticky")]
    pub bypass_when_sticky_hit: bool,
    #[serde(default)]
    pub enabled_targets: Vec<String>,
    #[serde(default)]
    pub overrides: BTreeMap<String, ParallelOverride>,
}

impl Default for ParallelSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            concurrency: default_concurrency(),
            refill_attempts: default_refill_attempts(),
            refill_interval_seconds: 0,
            spread_mode: ParallelSpreadMode::QueueOrder,
            trigger_mode: ParallelTriggerMode::Immediate,
            hedge_delay_seconds: default_hedge_delay_seconds(),
            bypass_when_sticky_hit: true,
            enabled_targets: Vec::new(),
            overrides: BTreeMap::new(),
        }
    }
}

/// 命中某条具体路由后解析出的有效并发参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveParallel {
    pub target_key: String,
    pub concurrency: usize,
    pub refill_attempts: usize,
    pub refill_interval_ms: u64,
    pub spread_mode: ParallelSpreadMode,
    pub trigger_mode: ParallelTriggerMode,
    pub hedge_delay_ms: u64,
    pub bypass_when_sticky_hit: bool,
}

impl ParallelSettings {
    /// 规范化白名单与覆盖键（去空白、去重、过滤无效覆盖）。
    pub fn normalize(&mut self) {
        let mut seen = HashSet::new();
        let mut cleaned = Vec::with_capacity(self.enabled_targets.len());
        for raw in self.enabled_targets.drain(..) {
            let key = normalize_target_key(&raw);
            if key.is_empty() {
                continue;
            }
            let dedupe = target_lookup_key(&key);
            if seen.insert(dedupe) {
                cleaned.push(key);
            }
        }
        self.enabled_targets = cleaned;

        let enabled_lookup: HashSet<String> = self
            .enabled_targets
            .iter()
            .map(|key| target_lookup_key(key))
            .collect();
        let mut next_overrides = BTreeMap::new();
        for (raw_key, value) in std::mem::take(&mut self.overrides) {
            let key = normalize_target_key(&raw_key);
            if key.is_empty() || !enabled_lookup.contains(&target_lookup_key(&key)) {
                continue;
            }
            next_overrides.insert(key, value);
        }
        self.overrides = next_overrides;
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_CONCURRENCY..=MAX_CONCURRENCY).contains(&self.concurrency) {
            return Err(format!("同时发起路数需在 {MIN_CONCURRENCY} 到 {MAX_CONCURRENCY} 之间"));
        }
        if self.refill_attempts > MAX_REFILL_ATTEMPTS {
            return Err(format!("失败补位次数不能超过 {MAX_REFILL_ATTEMPTS} 次"));
        }
        if self.refill_interval_seconds > MAX_REFILL_INTERVAL_SECONDS {
            return Err(format!("补位间隔不能超过 {MAX_REFILL_INTERVAL_SECONDS} 秒"));
        }
        if !(MIN_HEDGE_DELAY_SECONDS..=MAX_HEDGE_DELAY_SECONDS).contains(&self.hedge_delay_seconds) {
            return Err(format!(
                "首字等待阈值需在 {MIN_HEDGE_DELAY_SECONDS} 到 {MAX_HEDGE_DELAY_SECONDS} 秒之间"
            ));
        }
        if self.enabled_targets.len() > MAX_TARGETS {
            return Err(format!("生效名单最多支持 {MAX_TARGETS} 项"));
        }
        for target in &self.enabled_targets {
            validate_target_key(target)?;
        }
        for (target, item) in &self.overrides {
            validate_target_key(target)?;
            item.validate()?;
        }
        Ok(())
    }

    /// 按本次请求命中的路由目标（路由组优先，否则模型 ID）解析是否启用并发及生效参数。
    pub fn resolve_for(&self, group_id: Option<&str>, model: &str) -> Option<EffectiveParallel> {
        if !self.enabled {
            return None;
        }
        let target_key = if let Some(id) = group_id.map(str::trim).filter(|id| !id.is_empty()) {
            format!("group:{id}")
        } else {
            let trimmed = model.trim();
            if trimmed.is_empty() {
                return None;
            }
            format!("model:{trimmed}")
        };
        let lookup = target_lookup_key(&target_key);
        if !self
            .enabled_targets
            .iter()
            .any(|item| target_lookup_key(item) == lookup)
        {
            return None;
        }
        let override_cfg = self
            .overrides
            .iter()
            .find(|(key, _)| target_lookup_key(key) == lookup)
            .map(|(_, value)| value);
        let concurrency = override_cfg.map_or(self.concurrency, |o| o.concurrency) as usize;
        if concurrency < MIN_CONCURRENCY as usize {
            return None;
        }
        let refill_attempts = override_cfg.map_or(self.refill_attempts, |o| o.refill_attempts) as usize;
        let trigger_mode = override_cfg.map_or(self.trigger_mode, |o| o.trigger_mode);
        let hedge_delay_seconds = override_cfg.map_or(self.hedge_delay_seconds, |o| o.hedge_delay_seconds);
        Some(EffectiveParallel {
            target_key,
            concurrency,
            refill_attempts,
            refill_interval_ms: self.refill_interval_seconds.saturating_mul(1000),
            spread_mode: self.spread_mode,
            trigger_mode,
            hedge_delay_ms: hedge_delay_seconds.saturating_mul(1000),
            bypass_when_sticky_hit: self.bypass_when_sticky_hit,
        })
    }
}

pub fn normalize_target_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("model:") {
        let model = rest.trim();
        if model.is_empty() {
            String::new()
        } else {
            format!("model:{model}")
        }
    } else if let Some(rest) = trimmed.strip_prefix("group:") {
        let group = rest.trim();
        if group.is_empty() {
            String::new()
        } else {
            format!("group:{group}")
        }
    } else {
        String::new()
    }
}

pub fn target_lookup_key(key: &str) -> String {
    if let Some(rest) = key.strip_prefix("model:") {
        format!("model:{}", rest.trim().to_ascii_lowercase())
    } else {
        key.trim().to_string()
    }
}

fn validate_target_key(key: &str) -> Result<(), String> {
    if let Some(rest) = key.strip_prefix("model:") {
        if !rest.trim().is_empty() && rest.len() <= 200 {
            return Ok(());
        }
    } else if let Some(rest) = key.strip_prefix("group:") {
        if !rest.trim().is_empty() && rest.len() <= 128 {
            return Ok(());
        }
    }
    Err(format!("无效的并发目标标识：{key}"))
}

#[derive(Clone, Debug, Default)]
pub struct ParallelPolicySnapshot {
    pub settings: ParallelSettings,
    pub configured: bool,
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<ParallelPolicySnapshot> {
    if let Some(value) = raw.get(KEY_PARALLEL_POLICY) {
        if let Ok(mut settings) = serde_json::from_value::<ParallelSettings>(value.clone()) {
            settings.normalize();
            if settings.validate().is_ok() {
                return Arc::new(ParallelPolicySnapshot {
                    settings,
                    configured: true,
                });
            }
        }
    }
    Arc::new(ParallelPolicySnapshot::default())
}

pub fn snapshot() -> Arc<ParallelPolicySnapshot> {
    super::CONFIG
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|config| config.parallel_policy.clone()))
        .unwrap_or_default()
}

pub fn revision(snapshot: &ParallelPolicySnapshot) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            json!({
                "settings": snapshot.settings,
                "configured": snapshot.configured,
            })
            .to_string()
            .as_bytes()
        )
    )
}

pub fn save(
    mut settings: ParallelSettings,
    expected: &str,
) -> Result<Arc<ParallelPolicySnapshot>, GatewayError> {
    settings.normalize();
    settings.validate().map_err(GatewayError::bad_request)?;
    super::try_update_raw_fields(
        |raw| {
            if revision(&from_raw(raw)) != expected {
                return Err(GatewayError::with_status(
                    409,
                    "并发请求设置已在其他窗口修改，请重新读取后保存",
                ));
            }
            let value = serde_json::to_value(&settings)
                .map_err(|_| GatewayError::new("并发请求设置无法保存"))?;
            raw.insert(KEY_PARALLEL_POLICY.into(), value);
            Ok(())
        },
        || GatewayError::with_status(500, "并发请求设置保存失败，原设置保持不变"),
    )?;
    Ok(snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_spread_mode_is_queue_order_and_disabled() {
        let settings = ParallelSettings::default();
        assert!(!settings.enabled);
        assert_eq!(settings.spread_mode, ParallelSpreadMode::QueueOrder);
        assert_eq!(settings.trigger_mode, ParallelTriggerMode::Immediate);
        assert_eq!(settings.concurrency, 2);
        assert_eq!(settings.refill_attempts, 4);
        assert!(settings.bypass_when_sticky_hit);
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn resolve_matches_model_case_insensitively_and_prefers_override() {
        let mut settings = ParallelSettings {
            enabled: true,
            concurrency: 2,
            refill_attempts: 4,
            enabled_targets: vec!["model:Claude-Sonnet-4-5".into(), "group:grp-1".into()],
            ..Default::default()
        };
        settings.overrides.insert(
            "model:claude-sonnet-4-5".into(),
            ParallelOverride {
                concurrency: 3,
                refill_attempts: 6,
                trigger_mode: ParallelTriggerMode::Hedged,
                hedge_delay_seconds: 5,
            },
        );
        settings.normalize();

        let eff = settings
            .resolve_for(None, "claude-sonnet-4-5")
            .expect("model should resolve");
        assert_eq!(eff.concurrency, 3);
        assert_eq!(eff.refill_attempts, 6);
        assert_eq!(eff.trigger_mode, ParallelTriggerMode::Hedged);
        assert_eq!(eff.hedge_delay_ms, 5000);

        let grp = settings
            .resolve_for(Some("grp-1"), "coding-pro")
            .expect("group should resolve");
        assert_eq!(grp.concurrency, 2);
        assert_eq!(grp.refill_attempts, 4);

        assert!(settings.resolve_for(None, "gpt-5.4").is_none());
    }
}
