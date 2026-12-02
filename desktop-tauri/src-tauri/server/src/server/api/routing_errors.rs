use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::config::error_policy::{self, ErrorSettings};
use crate::server::errors::{management_error, GatewayError};
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

pub async fn get(State(state): State<ServerState>) -> Response {
    ok_json(view(&state, &error_policy::snapshot()))
}

pub async fn put(State(state): State<ServerState>, body: Bytes) -> Response {
    let result = (|| {
        let payload = parse_body(&body)?;
        let settings = payload.get("settings").cloned().ok_or_else(|| GatewayError::bad_request("缺少错误处理设置"))?;
        let settings = parse_settings(settings)?;
        let revision = payload["revision"].as_str().ok_or_else(|| GatewayError::bad_request("缺少设置版本，请重新读取"))?;
        error_policy::save(settings, revision)
    })();
    match result {
        Ok(snapshot) => ok_json(view(&state, &snapshot)),
        Err(error) => management_error(error.status_code, error.message),
    }
}

/// 解析客户端提交的错误处理设置；兼容旧前端在覆盖插件默认规则时附带的展示元数据字段，
/// 同时保留 `ErrorSettings` / `ErrorRule` 的 `deny_unknown_fields` 严格校验。
fn parse_settings(mut settings: Value) -> Result<ErrorSettings, GatewayError> {
    if let Some(overrides) = settings.get_mut("overrides").and_then(Value::as_array_mut) {
        for item in overrides {
            if let Some(map) = item.as_object_mut() {
                map.remove("pluginRuleId");
                map.remove("reason");
            }
        }
    }
    serde_json::from_value(settings).map_err(|_| GatewayError::bad_request("错误处理设置格式不正确"))
}

fn view(_state: &ServerState, snapshot: &error_policy::ErrorPolicySnapshot) -> Value {
    let mut providers = crate::server::core::providers::summary_json(|_| 0, &[]);
    for item in crate::server::core::custom_providers::list() {
        if let Some(id) = item["id"].as_str() {
            providers.push(json!({ "id": id, "label": item["name"].as_str().unwrap_or(id) }));
        }
    }
    let provider_rules = crate::server::core::plugin_host::error_rules::all_provider_rules();
    json!({ "settings": snapshot.settings, "defaults": ErrorSettings::default(),
        "revision": error_policy::revision(snapshot), "configured": snapshot.configured, "legacy": snapshot.legacy,
        "providers": providers.into_iter().map(|item| json!({ "id": item["id"], "label": item["label"] })).collect::<Vec<_>>(),
        "providerRules": provider_rules })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::config::error_policy::{CooldownMode, CooldownScope, ErrorAction, ErrorKind, ErrorRule, PluginErrorRule};

    #[test]
    fn parse_settings_accepts_plugin_rule_metadata_and_strips_it() {
        let mut settings = serde_json::to_value(ErrorSettings::default()).unwrap();
        let plugin_rule = PluginErrorRule {
            rule: ErrorRule {
                id: "plugin:codearts:balance".into(),
                name: "余额或积分不足".into(),
                kind: ErrorKind::Balance,
                statuses: Vec::new(),
                code: String::new(),
                provider: "codearts".into(),
                model: String::new(),
                enabled: true,
                action: ErrorAction::RetryThenSwitch,
                cooldown: CooldownMode::Upstream,
                fallback_seconds: 600,
                exponential: true,
                fallback_cap_seconds: 21_600,
                scope: CooldownScope::Account,
            },
            plugin_rule_id: "balance".into(),
            reason: "余额不足时冷却账号".into(),
        };
        settings["overrides"] = json!([plugin_rule]);

        let parsed = parse_settings(settings).expect("should accept plugin rule override payload");
        assert!(parsed.validate().is_ok());
        assert_eq!(parsed.overrides.len(), 1);
        assert_eq!(parsed.overrides[0].id, "plugin:codearts:balance");
        assert_eq!(parsed.overrides[0].action, ErrorAction::RetryThenSwitch);
    }

    #[test]
    fn parse_settings_still_rejects_unknown_fields() {
        let mut settings = serde_json::to_value(ErrorSettings::default()).unwrap();
        settings["overrides"] = json!([{
            "id": "rule-1",
            "name": "自定义规则",
            "kind": "balance",
            "statuses": [],
            "code": "",
            "provider": "codearts",
            "model": "",
            "enabled": true,
            "action": "retry_then_switch",
            "cooldown": "upstream",
            "fallbackSeconds": 600,
            "exponential": true,
            "fallbackCapSeconds": 21600,
            "scope": "account",
            "unexpectedField": true
        }]);

        assert!(parse_settings(settings).is_err());
    }
}
