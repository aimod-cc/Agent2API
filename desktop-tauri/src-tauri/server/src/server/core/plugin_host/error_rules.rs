//! 解析并缓存插件在握手阶段申报的「错误识别映射」与「默认错误处理例外」。
//!
//! 只消费受信任的插件握手 JSON，并对条数、状态码、业务码与冷却边界做严格裁剪；
//! 单个插件声明格式有误时仅跳过无效条目，不影响插件正常装载。

use std::collections::{BTreeMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use crate::server::config::error_policy::{
    CooldownMode, CooldownScope, DeclaredErrorPolicy, ErrorAction, ErrorKind, ErrorRule,
    PluginErrorClassification, PluginErrorRule, PluginErrorSemantic,
};
use crate::server::core::account_error_semantics::AccountErrorSemantic;

const MAX_RULES_PER_PROVIDER: usize = 32;
const MAX_CLASSIFICATIONS_PER_PROVIDER: usize = 64;
const MAX_SEMANTICS_PER_PROVIDER: usize = 32;
const MAX_SEMANTIC_CODES_PER_ENTRY: usize = 64;
const MAX_SEMANTIC_CODE_LEN: usize = 128;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSemantic {
    semantic: String,
    #[serde(default)]
    codes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawClassification {
    kind: ErrorKind,
    #[serde(default)]
    statuses: Vec<u16>,
    #[serde(default)]
    codes: Vec<String>,
    #[serde(default)]
    scope: Option<CooldownScope>,
    #[serde(default, alias = "hard_stop")]
    hard_stop: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRule {
    id: String,
    name: String,
    #[serde(default)]
    reason: String,
    kind: ErrorKind,
    #[serde(default)]
    statuses: Vec<u16>,
    #[serde(default)]
    code: String,
    #[serde(default)]
    model: String,
    #[serde(default = "yes")]
    enabled: bool,
    action: ErrorAction,
    cooldown: CooldownMode,
    #[serde(default = "default_fallback", alias = "fallback_seconds")]
    fallback_seconds: u64,
    #[serde(default)]
    exponential: bool,
    #[serde(default = "default_cap", alias = "fallback_cap_seconds")]
    fallback_cap_seconds: u64,
    #[serde(default = "default_scope")]
    scope: CooldownScope,
}

fn yes() -> bool { true }
fn default_fallback() -> u64 { 60 }
fn default_cap() -> u64 { 1800 }
fn default_scope() -> CooldownScope { CooldownScope::Auto }

fn clean_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

fn canonical_id(provider: &str, local_id: &str) -> Option<String> {
    let local: String = local_id
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        .take(64)
        .collect();
    if local.is_empty() {
        return None;
    }
    let full = format!("plugin:{provider}:{local}");
    (full.len() <= 128).then_some(full)
}

fn parse_provider(provider: &str, item: &Value) -> DeclaredErrorPolicy {
    let mut out = DeclaredErrorPolicy::default();
    if let Some(items) = item
        .get("error_classifications")
        .or_else(|| item.get("errorClassifications"))
        .and_then(Value::as_array)
    {
        for raw in items.iter().take(MAX_CLASSIFICATIONS_PER_PROVIDER) {
            let Ok(entry) = serde_json::from_value::<RawClassification>(raw.clone()) else { continue };
            let statuses: Vec<u16> = entry.statuses.into_iter().filter(|s| (400..600).contains(s)).take(32).collect();
            let codes: Vec<String> = entry
                .codes
                .into_iter()
                .map(|c| clean_text(&c, 128))
                .filter(|c| !c.is_empty())
                .take(64)
                .collect();
            if statuses.is_empty() && codes.is_empty() {
                continue;
            }
            out.classifications.push(PluginErrorClassification {
                kind: entry.kind,
                statuses,
                codes,
                scope: entry.scope,
                hard_stop: entry.hard_stop,
            });
        }
    }
    if let Some(items) = item
        .get("error_rules")
        .or_else(|| item.get("errorRules"))
        .and_then(Value::as_array)
    {
        let mut seen = HashSet::new();
        for raw in items.iter().take(MAX_RULES_PER_PROVIDER) {
            let Ok(entry) = serde_json::from_value::<RawRule>(raw.clone()) else { continue };
            let local_id = clean_text(&entry.id, 64);
            let Some(full_id) = canonical_id(provider, &local_id) else { continue };
            if !seen.insert(full_id.clone()) {
                continue;
            }
            let name = clean_text(&entry.name, 100);
            if name.is_empty() {
                continue;
            }
            let action = if entry.kind != ErrorKind::Auth && entry.action == ErrorAction::RefreshThenSwitch {
                ErrorAction::SwitchAccount
            } else {
                entry.action
            };
            let fallback_seconds = entry.fallback_seconds.clamp(1, 86_400);
            let fallback_cap_seconds = entry.fallback_cap_seconds.clamp(fallback_seconds, 86_400);
            let statuses: Vec<u16> = entry.statuses.into_iter().filter(|s| (400..600).contains(s)).take(50).collect();
            let code = clean_text(&entry.code, 256);
            let model = clean_text(&entry.model, 256);
            let reason = clean_text(&entry.reason, 240);
            let legacy_sdk_balance = local_id == "balance"
                && entry.kind == ErrorKind::Balance
                && action == ErrorAction::SwitchAccount
                && entry.cooldown == CooldownMode::Upstream
                && fallback_seconds == 600
                && !entry.exponential
                && fallback_cap_seconds == 1800
                && entry.scope == CooldownScope::Account
                && code.is_empty()
                && model.is_empty()
                && statuses == [402];
            let (exponential, fallback_cap_seconds, statuses) = if legacy_sdk_balance {
                (true, 21_600, Vec::new())
            } else {
                (entry.exponential, fallback_cap_seconds, statuses)
            };
            out.rules.push(PluginErrorRule {
                rule: ErrorRule {
                    id: full_id,
                    name,
                    kind: entry.kind,
                    extra_kinds: Vec::new(),
                    statuses,
                    code,
                    provider: provider.to_string(),
                    model,
                    enabled: entry.enabled,
                    action,
                    resends: None,
                    interval_seconds: None,
                    cooldown: entry.cooldown,
                    fallback_seconds,
                    exponential,
                    fallback_cap_seconds,
                    scope: entry.scope,
                },
                plugin_rule_id: local_id,
                reason,
            });
        }
    }
    if let Some(items) = item
        .get("error_semantics")
        .or_else(|| item.get("errorSemantics"))
        .and_then(Value::as_array)
    {
        for raw in items.iter().take(MAX_SEMANTICS_PER_PROVIDER) {
            let Ok(entry) = serde_json::from_value::<RawSemantic>(raw.clone()) else { continue };
            let Some(semantic) = AccountErrorSemantic::parse(&entry.semantic) else { continue };
            let codes: Vec<String> = entry
                .codes
                .into_iter()
                .map(|c| clean_text(&c, MAX_SEMANTIC_CODE_LEN))
                .filter(|c| !c.is_empty() && c.len() <= MAX_SEMANTIC_CODE_LEN)
                .take(MAX_SEMANTIC_CODES_PER_ENTRY)
                .collect();
            if codes.is_empty() {
                continue;
            }
            out.semantics.push(PluginErrorSemantic { semantic, codes });
        }
    }
    out
}

pub(super) fn parse(value: &Value) -> BTreeMap<String, DeclaredErrorPolicy> {
    let mut map = BTreeMap::new();
    let Some(items) = value.as_array() else { return map };
    for item in items {
        let Some(id) = item["id"].as_str().map(str::trim).filter(|id| !id.is_empty() && id.len() <= 128) else {
            continue;
        };
        let declared = parse_provider(id, item);
        if !declared.rules.is_empty() || !declared.classifications.is_empty() || !declared.semantics.is_empty() {
            map.insert(id.to_string(), declared);
        }
    }
    map
}

pub(crate) fn for_provider(provider: &str) -> DeclaredErrorPolicy {
    let Some(host) = super::host_for_provider(provider) else {
        return DeclaredErrorPolicy::default();
    };
    host.error_rules
        .lock()
        .ok()
        .and_then(|map| map.get(provider).cloned())
        .unwrap_or_default()
}

pub(crate) fn all_provider_rules() -> Vec<PluginErrorRule> {
    let mut out = Vec::new();
    for id in super::installed_ids() {
        let policy = for_provider(&id);
        out.extend(policy.rules);
    }
    out
}

pub(crate) fn semantic_for(provider: &str, code: &str) -> Option<AccountErrorSemantic> {
    if provider.is_empty() || code.is_empty() {
        return None;
    }
    let policy = for_provider(provider);
    policy
        .semantics
        .iter()
        .find(|entry| entry.codes.iter().any(|candidate| candidate == code))
        .map(|entry| entry.semantic)
}

pub(crate) fn semantic_for_any(code: &str) -> Option<AccountErrorSemantic> {
    if code.is_empty() {
        return None;
    }
    for id in super::installed_ids() {
        if let Some(semantic) = semantic_for(&id, code) {
            return Some(semantic);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_bounds_error_semantics_strictly() {
        let many_codes: Vec<String> = (0..80).map(|i| format!("code_{i}")).collect();
        let mut entries: Vec<Value> = (0..40)
            .map(|i| json!({ "semantic": "no_usage_retry", "codes": [format!("entry_{i}")] }))
            .collect();
        entries[0] = json!({
            "semantic": "relogin_required",
            "codes": many_codes,
        });
        entries[1] = json!({
            "semantic": "unknown_semantic",
            "codes": ["ignored_code"],
        });
        entries[2] = json!({
            "semantic": "refresh_unconfirmed",
            "codes": ["a".repeat(200), "   ", "ok_code"],
        });

        let parsed = parse(&json!([
            { "id": "demo", "error_semantics": entries },
            { "id": "camel", "errorSemantics": [{ "semantic": "account_ineligible", "codes": ["camel_code"] }] }
        ]));

        let demo = parsed.get("demo").expect("仅含 error_semantics 也应入表");
        assert_eq!(demo.semantics.len(), 31, "40 条裁剪到 32 条后跳过 1 条非法语义");
        assert_eq!(demo.semantics[0].semantic, AccountErrorSemantic::ReloginRequired);
        assert_eq!(demo.semantics[0].codes.len(), MAX_SEMANTIC_CODES_PER_ENTRY);
        assert_eq!(demo.semantics[1].semantic, AccountErrorSemantic::RefreshUnconfirmed);
        assert_eq!(demo.semantics[1].codes[0].len(), MAX_SEMANTIC_CODE_LEN);
        assert_eq!(demo.semantics[1].codes[1], "ok_code");

        let camel = parsed.get("camel").expect("应兼容 camelCase errorSemantics");
        assert_eq!(camel.semantics.len(), 1);
        assert_eq!(camel.semantics[0].semantic, AccountErrorSemantic::AccountIneligible);
        assert_eq!(camel.semantics[0].codes, vec!["camel_code"]);
    }
}
