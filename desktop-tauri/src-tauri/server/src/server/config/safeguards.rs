//! Claude Code Auto mode 服务器端安全检查（safeguards）配置。
//!
//! 默认关闭（`enabled: false`）；未在配置文件中显式写入时允许由环境变量兜底
//! （`AGENT2API_SAFEGUARDS_ENABLED`、`AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL`、
//! `AGENT2API_SAFEGUARDS_TIMEOUT_SECS`），配置文件中的显式值优先于环境变量。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const KEY_SAFEGUARDS: &str = "claudeAutoModeSafeguards";
pub const DEFAULT_TIMEOUT_SECS: u64 = 20;
pub const MIN_TIMEOUT_SECS: u64 = 5;
pub const MAX_TIMEOUT_SECS: u64 = 120;
pub const MAX_MODEL_LEN: usize = 256;

const ENV_ENABLED: &str = "AGENT2API_SAFEGUARDS_ENABLED";
const ENV_CLASSIFIER_MODEL: &str = "AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL";
const ENV_TIMEOUT_SECS: &str = "AGENT2API_SAFEGUARDS_TIMEOUT_SECS";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SafeguardsSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub classifier_model: String,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

impl Default for SafeguardsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            classifier_model: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

/// 部分更新补丁（`None` 表示保持原值不动）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SafeguardsPatch {
    pub enabled: Option<bool>,
    pub classifier_model: Option<String>,
    pub timeout_secs: Option<u64>,
}

impl SafeguardsPatch {
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.classifier_model.is_none()
            && self.timeout_secs.is_none()
    }
}

pub fn validate_classifier_model(model: &str) -> Result<String, String> {
    let trimmed = model.trim();
    if trimmed.chars().count() > MAX_MODEL_LEN || trimmed.chars().any(char::is_control) {
        return Err(format!(
            "classifierModel 不能超过 {MAX_MODEL_LEN} 个字符或包含控制字符"
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_timeout_secs(timeout_secs: u64) -> Result<u64, String> {
    if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
        return Err(format!(
            "timeoutSecs 必须是 {MIN_TIMEOUT_SECS}~{MAX_TIMEOUT_SECS} 的整数"
        ));
    }
    Ok(timeout_secs)
}

fn env_bool(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn env_classifier_model() -> Option<String> {
    let raw = std::env::var(ENV_CLASSIFIER_MODEL).ok()?;
    validate_classifier_model(&raw).ok().filter(|s| !s.is_empty())
}

fn env_timeout_secs() -> Option<u64> {
    let raw = std::env::var(ENV_TIMEOUT_SECS).ok()?;
    let parsed = raw.trim().parse::<u64>().ok()?;
    validate_timeout_secs(parsed).ok()
}

fn env_fallback() -> SafeguardsSettings {
    SafeguardsSettings {
        enabled: env_bool(ENV_ENABLED).unwrap_or(false),
        classifier_model: env_classifier_model().unwrap_or_default(),
        timeout_secs: env_timeout_secs().unwrap_or(DEFAULT_TIMEOUT_SECS),
    }
}

fn parse_from_value(value: Option<&Value>, fallback: SafeguardsSettings) -> SafeguardsSettings {
    let Some(obj) = value.and_then(Value::as_object) else {
        return fallback;
    };
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(fallback.enabled);
    let classifier_model = obj
        .get("classifierModel")
        .and_then(Value::as_str)
        .and_then(|s| validate_classifier_model(s).ok())
        .unwrap_or(fallback.classifier_model);
    let timeout_secs = obj
        .get("timeoutSecs")
        .and_then(|v| {
            crate::server::config::parse::int_in_range(
                v,
                MIN_TIMEOUT_SECS as i64,
                MAX_TIMEOUT_SECS as i64,
            )
            .map(|n| n as u64)
        })
        .unwrap_or(fallback.timeout_secs);
    SafeguardsSettings {
        enabled,
        classifier_model,
        timeout_secs,
    }
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<SafeguardsSettings> {
    Arc::new(parse_from_value(raw.get(KEY_SAFEGUARDS), env_fallback()))
}

pub fn current() -> Arc<SafeguardsSettings> {
    super::CONFIG
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|config| config.safeguards.clone())
        .unwrap_or_else(|| Arc::new(env_fallback()))
}

pub fn save_patch(patch: SafeguardsPatch) -> bool {
    if patch.is_empty() {
        return true;
    }
    super::store::update_raw_field_with(KEY_SAFEGUARDS, move |slot| {
        let mut next = parse_from_value(Some(slot), env_fallback());
        if let Some(enabled) = patch.enabled {
            next.enabled = enabled;
        }
        if let Some(model) = patch.classifier_model {
            next.classifier_model = model;
        }
        if let Some(timeout_secs) = patch.timeout_secs {
            next.timeout_secs = timeout_secs;
        }
        if let Ok(value) = serde_json::to_value(next) {
            *slot = value;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_to_disabled_and_valid_timeout() {
        let fallback = SafeguardsSettings::default();
        let parsed = parse_from_value(None, fallback.clone());
        assert_eq!(parsed, fallback);
        assert!(!parsed.enabled);
        assert!(parsed.classifier_model.is_empty());
        assert_eq!(parsed.timeout_secs, DEFAULT_TIMEOUT_SECS);
    }

    #[test]
    fn file_values_override_env_fallback() {
        let fallback = SafeguardsSettings {
            enabled: true,
            classifier_model: "env-model".to_string(),
            timeout_secs: 30,
        };
        let file_val = json!({
            "enabled": false,
            "classifierModel": "  claude-haiku-4-5  ",
            "timeoutSecs": 45
        });
        let parsed = parse_from_value(Some(&file_val), fallback);
        assert!(!parsed.enabled);
        assert_eq!(parsed.classifier_model, "claude-haiku-4-5");
        assert_eq!(parsed.timeout_secs, 45);
    }

    #[test]
    fn out_of_range_timeout_falls_back_cleanly() {
        let fallback = SafeguardsSettings {
            enabled: false,
            classifier_model: String::new(),
            timeout_secs: 25,
        };
        let bad = json!({
            "enabled": true,
            "timeoutSecs": 999
        });
        let parsed = parse_from_value(Some(&bad), fallback);
        assert!(parsed.enabled);
        assert_eq!(parsed.timeout_secs, 25);
    }

    #[test]
    fn validates_model_and_timeout_bounds() {
        assert_eq!(validate_classifier_model("  gpt-4o-mini ").unwrap(), "gpt-4o-mini");
        assert!(validate_classifier_model("bad\nmodel").is_err());
        assert!(validate_classifier_model(&"a".repeat(MAX_MODEL_LEN + 1)).is_err());
        assert!(validate_timeout_secs(MIN_TIMEOUT_SECS).is_ok());
        assert!(validate_timeout_secs(MAX_TIMEOUT_SECS).is_ok());
        assert!(validate_timeout_secs(MIN_TIMEOUT_SECS - 1).is_err());
        assert!(validate_timeout_secs(MAX_TIMEOUT_SECS + 1).is_err());
    }
}
