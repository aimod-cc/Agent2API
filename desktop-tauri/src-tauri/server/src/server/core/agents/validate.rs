use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;

use super::{ClientDef, Profile};
use crate::server::core::api_keys::KeyListModes;
use crate::server::core::key_scope::KeyScope;

#[derive(Clone, Debug)]
pub struct GatewayKeyRecord {
    pub id: String,
    pub name: String,
    pub key: String,
    pub allowed_models: Vec<String>,
    pub allowed_providers: Vec<String>,
    pub allowed_accounts: Vec<String>,
    pub allowed_routing_groups: Vec<String>,
    pub list_modes: KeyListModes,
}

#[derive(Clone, Debug)]
pub struct GatewayContext {
    pub base_url: String,
    pub default_model: String,
    pub keys: Vec<GatewayKeyRecord>,
    pub allow_remote_host: bool,
}

thread_local! {
    static GATEWAY_CONTEXT: RefCell<Option<GatewayContext>> = const { RefCell::new(None) };
}

struct GatewayContextGuard(Option<GatewayContext>);

impl Drop for GatewayContextGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        GATEWAY_CONTEXT.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

/// 在当前线程作用域内覆盖网关上下文（供桌面远端模式在本地读写客户端配置时复用核心逻辑）。
pub fn with_gateway_context<T>(ctx: &GatewayContext, f: impl FnOnce() -> T) -> T {
    let prev = GATEWAY_CONTEXT.with(|slot| slot.borrow_mut().replace(ctx.clone()));
    let _guard = GatewayContextGuard(prev);
    f()
}

pub fn active_gateway_base() -> Option<String> {
    GATEWAY_CONTEXT.with(|slot| slot.borrow().as_ref().map(|ctx| ctx.base_url.clone()))
}

pub fn gateway_base_or(port: u16) -> String {
    active_gateway_base().unwrap_or_else(|| format!("http://127.0.0.1:{port}"))
}

pub fn profile(def: &ClientDef, profile: &Profile) -> Result<(), String> {
    profile_at(def, None, profile)
}

pub fn profile_at(def: &ClientDef, path: Option<&Path>, profile: &Profile) -> Result<(), String> {
    if profile.id.is_empty() || profile.id.len() > 200 || profile.id.chars().any(char::is_control) {
        return Err("方案 ID 无效".into());
    }
    if profile.name.is_empty() || profile.name.len() > 300 {
        return Err("请填写方案名称".into());
    }
    if !def.writable {
        return Err(def.note.into());
    }
    if !def.protocols.contains(&profile.protocol.as_str()) {
        return Err("这个客户端不支持所选协议".into());
    }
    if !matches!(
        profile.kind.as_str(),
        "gateway" | "official" | "relay" | "local"
    ) {
        return Err("配置来源无效".into());
    }
    if profile.kind == "gateway" && !def.gateway {
        return Err("这个客户端不能接入本网关".into());
    }
    let inherited_official = profile.base_url.is_empty()
        && profile.auth_mode == "preserve"
        && !profile.native.settings.is_null();
    if !inherited_official {
        let url = url::Url::parse(&profile.base_url)
            .map_err(|_| "请填写完整的 http 或 https 接口地址")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err("接口地址必须是 http 或 https，且不能包含账号、密码或片段".into());
        }
        if profile.kind == "gateway" {
            let remote_base = GATEWAY_CONTEXT.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .filter(|ctx| ctx.allow_remote_host)
                    .map(|ctx| ctx.base_url.clone())
            });
            if let Some(gateway_base) = remote_base {
                if !super::is_gateway(&profile.base_url, &gateway_base) {
                    return Err("本网关方案的地址或端口与当前所连服务器不一致，请重新选择本网关来源".into());
                }
            } else if !matches!(
                url.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
            ) {
                return Err("本网关方案必须指向网关所在机器的回环地址".into());
            }
        }
        let trimmed_path = url.path().trim_end_matches('/');
        if profile.protocol == "gemini" {
            if def.id == "zcode" {
                if trimmed_path.ends_with("/models")
                    || trimmed_path.contains(":generateContent")
                    || trimmed_path.contains(":streamGenerateContent")
                {
                    return Err("请填写 Gemini 接口基址（通常以 /v1beta 结尾），不要附加 /models 或 generateContent 路径".into());
                }
                if profile.kind == "gateway" && !trimmed_path.ends_with("/v1beta") {
                    return Err("ZCode 的 Gemini 协议接入本网关时，接口地址需以 /v1beta 结尾".into());
                }
            } else if trimmed_path.ends_with("/v1beta")
                || trimmed_path.contains(":generateContent")
                || trimmed_path.contains(":streamGenerateContent")
            {
                return Err("Gemini 请填写服务根地址，客户端会自行追加 API 版本和请求路径".into());
            }
        }
        if def.id == "claude-desktop"
            && profile.kind == "gateway"
            && !trimmed_path.ends_with("/claude-desktop")
        {
            return Err("Claude Desktop 接入本网关时，接口地址需以 /claude-desktop 结尾".into());
        }
        if profile.protocol != "gemini"
            && def.id != "workbuddy"
            && ["/chat/completions", "/responses", "/messages"]
                .iter()
                .any(|suffix| url.path().ends_with(suffix))
        {
            return Err("请填写接口基址，不要附加 messages、responses 或 chat/completions".into());
        }
    }
    if !matches!(
        profile.auth_mode.as_str(),
        "gateway" | "key" | "env" | "none" | "preserve"
    ) {
        return Err("认证方式无效".into());
    }
    if profile.auth_mode == "gateway" && profile.kind != "gateway" {
        return Err("本网关认证不能用于其他服务".into());
    }
    if profile.auth_mode == "key" && profile.api_key.trim().is_empty() {
        return Err("请填写 API Key".into());
    }
    if profile.api_key.contains(['\r', '\n']) {
        return Err("API Key 不能包含换行".into());
    }
    if profile.auth_mode == "env" && !def.env_key {
        return Err("这个客户端不支持本页的环境变量认证方式".into());
    }
    if profile.auth_mode == "env" && !valid_env(&profile.env_key) {
        return Err("请填写有效的环境变量名".into());
    }
    if def.id == "zed" && !matches!(profile.auth_mode.as_str(), "preserve" | "none") {
        return Err("请在 Zed 中配置 API Key，本页不会写入系统凭证".into());
    }
    let optional_catalog = (matches!(def.id, "codex" | "claude-code") && profile.models.is_empty())
        || (def.id == "claude-desktop" && profile.kind != "gateway" && profile.models.is_empty());
    if def.models && !optional_catalog {
        if profile.models.is_empty() || profile.models.len() > 200 {
            return Err("请配置至少一个模型，最多 200 个".into());
        }
        let supports_context =
            super::model_config::supports_field(def, path, &profile.protocol, "contextWindow");
        let supports_output =
            super::model_config::supports_field(def, path, &profile.protocol, "maxOutputTokens");
        let mut ids = HashSet::new();
        for model in &profile.models {
            if model.id.trim().is_empty()
                || model.id.len() > 400
                || model.id.chars().any(char::is_control)
                || !ids.insert(&model.id)
            {
                return Err("模型 ID 不能为空或重复".into());
            }
            if def.id == "claude-desktop"
                && profile.kind != "gateway"
                && !crate::server::core::claude_desktop_models::is_claude_safe_model_id(&model.id)
            {
                return Err(format!(
                    "直连模式下 Claude Desktop 仅支持 claude-sonnet-* / claude-opus-* / claude-haiku-* / claude-fable-* 模型名，不支持「{}」；使用其他模型请切换为「本网关」模式",
                    model.id
                ));
            }
            if (supports_context
                && model
                    .context_window
                    .is_some_and(|value| value == 0 || value > 100_000_000))
                || (supports_output
                    && model
                        .max_output_tokens
                        .is_some_and(|value| value == 0 || value > 100_000_000))
            {
                return Err("模型 Token 上限必须是 1 到 1 亿之间的整数".into());
            }
            if matches!(def.id, "zed" | "kimi-code" | "crush") && model.context_window.is_none() {
                return Err("这个客户端的自定义模型必须填写上下文窗口".into());
            }
            if def.id == "crush"
                && (model.max_output_tokens.is_none()
                    || model.supports_images.is_none()
                    || model.supports_reasoning.is_none())
            {
                return Err(
                    "Crush 自定义模型需要填写输出上限、图片与思考能力，不能猜测这些必要字段".into(),
                );
            }
            let levels = super::model_config::levels(def.id, &model.reasoning_levels);
            if !model.effort.is_empty()
                && model.effort != "default"
                && (!model.reasoning_levels.contains(&model.effort) || !levels.contains(&model.effort))
            {
                return Err(format!("模型 {} 或客户端不支持所选思考等级", model.id));
            }
        }
        if def.default_model && !profile.models.iter().any(|model| model.id == profile.model) {
            return Err("默认模型必须是模型列表中的一项".into());
        }
    } else if def.default_model
        && profile.model.is_empty()
        && !inherited_official
        && !(def.id == "claude-desktop" && profile.kind != "gateway" && profile.models.is_empty())
    {
        return Err("请选择或填写模型 ID".into());
    }
    if !profile.effort.is_empty() && profile.effort != "default" {
        if !def.effort {
            return Err("这个客户端未开放思考等级编辑".into());
        }
        let levels: &[&str] = match def.id {
            "codex" => &["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"],
            "claude-code" => &["low", "medium", "high", "xhigh", "max", "auto"],
            "dsh" => &["off", "none", "minimal", "low", "medium", "high", "xhigh", "max"],
            _ => &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
        };
        if !levels.contains(&profile.effort.as_str()) {
            return Err("这个客户端不支持所选思考等级".into());
        }
        if matches!(def.id, "cline" | "crush" | "dsh" | "codex") {
            if let Some(model) = profile.models.iter().find(|model| model.id == profile.model) {
                let level = if def.id == "dsh" && profile.effort == "none" { "off" } else { &profile.effort };
                if model.supports_reasoning == Some(false) || (!model.reasoning_levels.is_empty()
                    && !super::model_config::levels(def.id, &model.reasoning_levels).iter().any(|value| value == level)) {
                    return Err("默认模型不支持所选思考等级，请重新选择".into());
                }
            }
        }
    }
    Ok(())
}

pub fn valid_env(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub fn credential(profile: &Profile) -> Result<Option<String>, String> {
    match profile.auth_mode.as_str() {
        "key" => Ok(Some(profile.api_key.clone())),
        "gateway" => {
            let (key, scope) = gateway_credential(&profile.gateway_key_id)?;
            let wanted = profile.models.iter().map(|model| model.id.as_str()).chain([
                profile.model.as_str(), profile.claude_models.opus.as_str(),
                profile.claude_models.sonnet.as_str(), profile.claude_models.haiku.as_str(),
                profile.claude_models.subagent.as_str(),
            ]);
            if scope.as_ref().is_some_and(|scope| {
                wanted.filter(|id| !id.is_empty()).any(|id| !model_allowed_in_scope(scope, id))
            }) {
                return Err("所选网关 Key 不允许使用方案中的全部模型".into());
            }
            Ok(Some(key))
        }
        "none" => Ok(Some(String::new())),
        "preserve" => {
            if !profile.api_key.is_empty() {
                Ok(Some(profile.api_key.clone()))
            } else {
                Ok(None)
            }
        }
        "env" => Ok(None),
        _ => Err("认证方式无效".into()),
    }
}

fn model_allowed_in_scope(scope: &KeyScope, model: &str) -> bool {
    if let Some((target_provider, inner_model)) =
        crate::server::core::providers::catalog::split_provider_prefixed_model(model)
    {
        let label = crate::server::core::providers::label_of(&target_provider);
        let suffix = label.trim();
        let canonical_suffix = format!("{inner_model}/{suffix}");
        let legacy_prefix = format!("{suffix}/{inner_model}");
        let id_suffix = format!("{inner_model}/{target_provider}");
        let id_prefix = format!("{target_provider}/{inner_model}");
        crate::server::core::key_scope::allows_model_equivalents(
            Some(scope),
            &[model, &canonical_suffix, &legacy_prefix, &id_suffix, &id_prefix],
        )
    } else {
        scope.allows_model(model)
    }
}

pub fn gateway_credential(id: &str) -> Result<(String, Option<KeyScope>), String> {
    if let Some(result) = GATEWAY_CONTEXT.with(|slot| {
        slot.borrow().as_ref().map(|ctx| {
            if ctx.keys.is_empty() {
                return Err("网关未配置可用 API Key，请先在「网关 Key」页创建并启用".into());
            }
            let entry = if id.is_empty() {
                ctx.keys.first()
            } else {
                ctx.keys.iter().find(|entry| entry.id == id)
            }
            .ok_or_else(|| "所选网关 Key 已删除、停用或无法解密".to_string())?;
            let scope = if entry.id == "env" {
                None
            } else {
                Some(KeyScope::from_lists_with_modes(
                    &entry.allowed_providers,
                    &entry.allowed_accounts,
                    &entry.allowed_routing_groups,
                    &entry.allowed_models,
                    entry.list_modes,
                ))
            };
            Ok((entry.key.clone(), scope))
        })
    }) {
        return result;
    }
    let snapshot = crate::server::config::current();
    let active = snapshot.active_api_keys();
    if active.is_empty() {
        return Err("网关未配置可用 API Key，请先在「网关 Key」页创建并启用".into());
    }
    let entries = crate::server::core::api_keys::entries_from(&snapshot.raw());
    let key = if id == "env" {
        crate::server::config::parse::env_api_key_value()
    } else if id.is_empty() {
        active.first().cloned()
    } else {
        entries.iter().find(|entry| entry.is_usable() && entry.id == id && active.contains(&entry.key))
            .map(|entry| entry.key.clone())
    }.filter(|key| active.contains(key)).ok_or("所选网关 Key 已删除、停用或无法解密")?;
    let scope = if crate::server::config::parse::env_api_key_value().as_deref() == Some(key.as_str()) {
        None
    } else {
        entries.iter().find(|entry| entry.is_usable() && entry.key == key).map(KeyScope::from_entry)
    };
    Ok((key, scope))
}

pub fn require_gateway_url_for(profile: &Profile, gateway_base: &str) -> Result<(), String> {
    if profile.kind == "gateway" && !super::is_gateway(&profile.base_url, gateway_base) {
        return Err("本网关方案的地址或端口与当前网关不一致，请重新选择本网关来源".into());
    }
    Ok(())
}

pub fn require_gateway_url(profile: &Profile, port: u16) -> Result<(), String> {
    let gateway_base = gateway_base_or(port);
    require_gateway_url_for(profile, &gateway_base)
}

pub fn value_object(value: &mut Value) -> Result<&mut serde_json::Map<String, Value>, String> {
    value
        .as_object_mut()
        .ok_or_else(|| "配置结构与客户端原生对象不一致，拒绝覆盖".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::agents::{registry, Model};
    use std::path::Path;

    fn sample_profile(protocol: &str, context_window: Option<u64>, max_output_tokens: Option<u64>) -> Profile {
        Profile {
            id: "test-profile".into(),
            name: "Agent2API".into(),
            kind: "gateway".into(),
            protocol: protocol.into(),
            base_url: "http://127.0.0.1:3065/v1".into(),
            model: "deepseek-v4.1-flash-1017".into(),
            auth_mode: "gateway".into(),
            models: vec![Model {
                id: "deepseek-v4.1-flash-1017".into(),
                name: "DeepSeek V4.1 Flash 1017".into(),
                context_window,
                max_output_tokens,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn ignores_unwritable_output_limit_for_codex_claude_and_kimi() {
        let codex = registry::find("codex").unwrap();
        assert!(profile(codex, &sample_profile("responses", Some(1_048_576), Some(0))).is_ok());
        assert!(profile(codex, &sample_profile("responses", Some(0), None)).is_err());

        let claude = registry::find("claude-code").unwrap();
        assert!(profile(claude, &sample_profile("anthropic", Some(0), Some(0))).is_ok());

        let kimi = registry::find("kimi-code").unwrap();
        let modern_kimi = Path::new("/tmp/kimi-modern/config.toml");
        let legacy_kimi = Path::new("/tmp/.kimi/config.toml");
        assert!(profile_at(kimi, Some(modern_kimi), &sample_profile("openai_chat", Some(262_144), Some(0))).is_ok());
        assert!(profile_at(kimi, Some(legacy_kimi), &sample_profile("anthropic", Some(262_144), Some(0))).is_ok());
        assert!(profile_at(kimi, Some(modern_kimi), &sample_profile("anthropic", Some(262_144), Some(0))).is_err());

        let opencode = registry::find("opencode").unwrap();
        assert!(profile(opencode, &sample_profile("openai_chat", Some(262_144), Some(0))).is_err());
    }

    #[test]
    fn remote_gateway_context_allows_matching_remote_url_and_resolves_scoped_keys() {
        let ctx = GatewayContext {
            base_url: "https://gateway.example.com:8443".into(),
            default_model: "deepseek-v4.1-flash-1017".into(),
            keys: vec![GatewayKeyRecord {
                id: "k1".into(),
                name: "Remote Key".into(),
                key: "sk-remote-secret-123456".into(),
                allowed_models: vec!["deepseek-v4.1-flash-1017".into()],
                allowed_providers: Vec::new(),
                allowed_accounts: Vec::new(),
                allowed_routing_groups: Vec::new(),
                list_modes: KeyListModes::default(),
            }],
            allow_remote_host: true,
        };
        let workbuddy = registry::find("workbuddy").unwrap();
        let mut p = sample_profile("openai_chat", Some(128_000), Some(8_192));
        p.base_url = "https://gateway.example.com:8443/v1".into();
        p.gateway_key_id = "k1".into();

        // Without remote context, non-loopback gateway URL is rejected
        assert!(profile(workbuddy, &p).is_err());

        with_gateway_context(&ctx, || {
            assert!(profile(workbuddy, &p).is_ok());
            assert!(require_gateway_url(&p, 0).is_ok());
            assert_eq!(
                credential(&p).unwrap().as_deref(),
                Some("sk-remote-secret-123456")
            );

            // Different remote origin is rejected
            let mut wrong = p.clone();
            wrong.base_url = "https://other.example.com/v1".into();
            assert!(profile(workbuddy, &wrong).is_err());
            assert!(require_gateway_url(&wrong, 0).is_err());

            // Model outside key allowlist is rejected
            let mut disallowed = p.clone();
            disallowed.model = "claude-opus-4-6".into();
            disallowed.models[0].id = "claude-opus-4-6".into();
            assert!(credential(&disallowed).is_err());
        });
    }

    #[test]
    fn zcode_and_gemini_cli_enforce_distinct_gemini_base_url_rules() {
        let zcode = registry::find("zcode").unwrap();
        let mut p = sample_profile("gemini", Some(1_048_576), Some(65_536));
        p.auth_mode = "key".into();
        p.api_key = "sk-test".into();

        // ZCode 网关模式必须带 /v1beta
        p.base_url = "http://127.0.0.1:3065/v1beta".into();
        assert!(profile(zcode, &p).is_ok());
        p.base_url = "http://127.0.0.1:3065".into();
        assert!(profile(zcode, &p).is_err());
        p.base_url = "http://127.0.0.1:3065/v1".into();
        assert!(profile(zcode, &p).is_err());

        // ZCode 自定义服务允许 /v1beta 及兼容代理基址，但拒绝 /models 与动作路径
        p.kind = "official".into();
        p.base_url = "https://generativelanguage.googleapis.com/v1beta".into();
        assert!(profile(zcode, &p).is_ok());
        p.base_url = "https://opencode.ai/inference/go/google/v1beta".into();
        assert!(profile(zcode, &p).is_ok());
        p.base_url = "https://generativelanguage.googleapis.com/v1beta/models".into();
        assert!(profile(zcode, &p).is_err());
        p.base_url = "https://generativelanguage.googleapis.com/v1beta/models/gemini-4-neon:streamGenerateContent".into();
        assert!(profile(zcode, &p).is_err());

        // Gemini CLI 保持原规则：拒绝 /v1beta，接受根地址
        let gemini_cli = registry::find("gemini-cli").unwrap();
        let mut g = Profile::new("g-1", "Agent2API", "gemini", "http://127.0.0.1:3065");
        g.kind = "gateway".into();
        g.auth_mode = "key".into();
        g.api_key = "sk-test".into();
        g.model = "gemini-4-neon".into();
        assert!(profile(gemini_cli, &g).is_ok());
        g.base_url = "http://127.0.0.1:3065/v1beta".into();
        assert!(profile(gemini_cli, &g).is_err());
    }

    #[test]
    fn claude_desktop_enforces_gateway_suffix_and_direct_safe_models() {
        let desktop = registry::find("claude-desktop").unwrap();
        let mut gw = Profile::new(
            "cd-gw",
            "Agent2API",
            "anthropic",
            "http://127.0.0.1:3065/claude-desktop",
        );
        gw.kind = "gateway".into();
        gw.auth_mode = "key".into();
        gw.api_key = "sk-test".into();
        gw.model = "deepseek-v4".into();
        gw.models = vec![Model {
            id: "deepseek-v4".into(),
            name: "DeepSeek V4".into(),
            ..Default::default()
        }];
        assert!(profile(desktop, &gw).is_ok());

        // 本网关缺少 /claude-desktop 后缀必须拒绝
        let mut wrong_gw = gw.clone();
        wrong_gw.base_url = "http://127.0.0.1:3065".into();
        assert!(profile(desktop, &wrong_gw).is_err());

        // 直连允许留空模型列表自动发现
        let mut direct = Profile::new("cd-direct", "Direct", "anthropic", "https://api.example.com");
        direct.kind = "relay".into();
        direct.auth_mode = "key".into();
        direct.api_key = "sk-direct".into();
        assert!(profile(desktop, &direct).is_ok());

        // 直连手动填安全 Claude 模型合法
        direct.model = "claude-sonnet-4-6".into();
        direct.models = vec![Model {
            id: "claude-sonnet-4-6".into(),
            name: "Claude Sonnet 4.6".into(),
            ..Default::default()
        }];
        assert!(profile(desktop, &direct).is_ok());

        // 直连手动填非安全模型必须拒绝
        direct.model = "deepseek-v4".into();
        direct.models[0].id = "deepseek-v4".into();
        assert!(profile(desktop, &direct).is_err());
    }

    #[test]
    fn scoped_gateway_key_accepts_hermes_collapsed_provider_model_equivalent() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::scoped_gateway_key_accepts_hermes_collapsed_provider_model_equivalent"
            ),
            || {
                let dir = tempfile::tempdir().unwrap();
                let db = crate::server::db::Db::open(&dir.path().join("agent2api.db")).unwrap();
                crate::server::config::init(Some(db));
                assert!(crate::server::config::set_routing(
                    crate::server::config::RoutingPatch {
                        provider_prefixed_models: Some(true),
                        ..Default::default()
                    }
                ));

                let ctx = GatewayContext {
                    base_url: "http://127.0.0.1:3065".into(),
                    default_model: "deepseek-v4.1-flash/WorkBuddy 国内版".into(),
                    allow_remote_host: false,
                    keys: vec![GatewayKeyRecord {
                        id: "k-hermes".into(),
                        name: "Hermes".into(),
                        key: "sk-hermes".into(),
                        allowed_models: vec!["deepseek-v4.1-flash/WorkBuddy 国内版".into()],
                        allowed_providers: Vec::new(),
                        allowed_accounts: Vec::new(),
                        allowed_routing_groups: Vec::new(),
                        list_modes: KeyListModes::default(),
                    }],
                };

                with_gateway_context(&ctx, || {
                    let mut p = Profile::new(
                        "h-1",
                        "Agent2API",
                        "openai_chat",
                        "http://127.0.0.1:3065/hermes/v1",
                    );
                    p.kind = "gateway".into();
                    p.auth_mode = "gateway".into();
                    p.gateway_key_id = "k-hermes".into();
                    p.model = "WorkBuddy-国内版/deepseek-v4.1-flash".into();
                    p.models = vec![Model {
                        id: "WorkBuddy-国内版/deepseek-v4.1-flash".into(),
                        ..Default::default()
                    }];
                    assert!(credential(&p).is_ok());

                    let mut denied = p.clone();
                    denied.model = "WorkBuddy-国内版/claude-opus-4-6".into();
                    denied.models[0].id = "WorkBuddy-国内版/claude-opus-4-6".into();
                    assert!(credential(&denied).is_err());
                });
            },
        );
    }
}
