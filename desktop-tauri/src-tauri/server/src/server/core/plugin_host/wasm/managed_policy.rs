//! 托管登录的静态权限；浏览器来源与 API 出站来源独立审批。
//! Google code/state、CatPaw Passport 与 Kiro 双阶段回调各用固定配置，不能互借来源或输入方式。
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub methods: Vec<u64>,
    #[serde(default)]
    pub loopback_profiles: Vec<String>,
    #[serde(default)]
    pub custom_loopback_profiles: Vec<CustomLoopbackProfile>,
    #[serde(default)]
    pub authorization_origins: Vec<String>,
}

fn default_true() -> bool { true }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallbackMethod {
    #[default]
    Get,
    PostForm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GenericCallbackRule {
    pub callback_method: CallbackMethod,
    pub require_state: bool,
    pub state_param: String,
    pub code_param: String,
    pub redirect_in_query: bool,
    pub redirect_param: String,
    pub allow_poll_completion: bool,
}

impl Default for GenericCallbackRule {
    fn default() -> Self {
        Self {
            callback_method: CallbackMethod::Get,
            require_state: true,
            state_param: "state".to_string(),
            code_param: "code".to_string(),
            redirect_in_query: true,
            redirect_param: "redirect_uri".to_string(),
            allow_poll_completion: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomLoopbackProfile {
    pub id: String,
    pub method: u64,
    pub host: String,
    pub path: String,
    pub ports: Vec<u16>,
    pub authorization_origins: Vec<String>,
    #[serde(default)]
    pub callback_method: CallbackMethod,
    #[serde(default = "default_true")]
    pub require_state: bool,
    #[serde(default)]
    pub state_param: Option<String>,
    #[serde(default)]
    pub code_param: Option<String>,
    #[serde(default = "default_true")]
    pub redirect_in_query: bool,
    #[serde(default)]
    pub redirect_param: Option<String>,
    #[serde(default)]
    pub allow_poll_completion: bool,
}

impl CustomLoopbackProfile {
    pub(crate) fn rule(&self) -> GenericCallbackRule {
        GenericCallbackRule {
            callback_method: self.callback_method,
            require_state: self.require_state,
            state_param: self.state_param.clone().unwrap_or_else(|| "state".to_string()),
            code_param: self.code_param.clone().unwrap_or_else(|| "code".to_string()),
            redirect_in_query: self.redirect_in_query,
            redirect_param: self.redirect_param.clone().unwrap_or_else(|| "redirect_uri".to_string()),
            allow_poll_completion: self.allow_poll_completion,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallbackKind {
    GoogleCode,
    AutoclawCode,
    CatpawPassport,
    KiroPortal,
    KiroAws,
    TraeCode,
    GenericOAuthCode,
}

pub(crate) const TRAE_PROFILE: &str = "trae.pkce.v1";
pub(crate) const TRAE_AUTHORIZATION_ORIGIN: &str = "https://www.trae.cn";

pub(crate) const KIRO_PORTAL_PROFILE: &str = "kiro.portal.v1";
pub(crate) const KIRO_AWS_PROFILE: &str = "kiro.aws.v1";
pub(crate) const KIRO_PORTAL_ORIGIN: &str = "https://app.kiro.dev";
pub(crate) const KIRO_AWS_ORIGINS: &[&str] = super::aws_oidc::ORIGINS;
pub(crate) const KIRO_PORTS: &[u16] = &[
    3128, 4649, 6588, 8008, 9091, 49153, 50153, 51153, 52153, 53153,
];

pub(crate) const CATPAW_PROFILE: &str = "catpaw.passport.v1";
pub(crate) const CATPAW_ORIGIN: &str = "https://catpaw.meituan.com";
pub(crate) const CATPAW_LOGIN_ENTRY: &str = "https://catpaw.meituan.com/api/gateway/passport/login-entry";

#[derive(Clone)]
pub(crate) struct Profile {
    pub id: String,
    pub host: String,
    pub path: String,
    pub ports: Vec<u16>,
    pub origins: Vec<String>,
    pub callback: CallbackKind,
    pub generic: Option<GenericCallbackRule>,
}

fn builtin_profile(
    id: &str,
    host: &str,
    path: &str,
    ports: &[u16],
    origins: &[&str],
    callback: CallbackKind,
) -> Profile {
    Profile {
        id: id.to_string(),
        host: host.to_string(),
        path: path.to_string(),
        ports: ports.to_vec(),
        origins: origins.iter().map(|origin| (*origin).to_string()).collect(),
        callback,
        generic: None,
    }
}

fn approved(provider: &str, method: u64, id: &str) -> Option<Profile> {
    match (provider, method, id) {
        // 端口/路径：本仓原生 autoclaw/callback_server.rs 与公开 opencode-autoclaw-auth。
        // 来源：https://developers.google.com/identity/protocols/oauth2/native-app。
        ("autoclaw-intl", 0, "autoclaw-intl.zai.v1") => Some(builtin_profile(
            "autoclaw-intl.zai.v1", "localhost", "/auth/callback-zai",
            &[18432, 19654, 19723, 53699], &[], CallbackKind::AutoclawCode,
        )),
        ("autoclaw-intl", 1, "autoclaw-intl.google.v1") => Some(builtin_profile(
            "autoclaw-intl.google.v1", "localhost", "/auth/callback-google",
            &[18432, 19654, 19723, 53699], &["https://accounts.google.com"], CallbackKind::GoogleCode,
        )),
        // 本仓 CatPaw 原生 login.rs/callback_server.rs 的客户端实证；只批准 Passport。
        // 0 仅表示绑定时向操作系统申请端口，返回 URL 必须使用实际 local_addr().port()。
        ("catpaw", 0, CATPAW_PROFILE) => Some(builtin_profile(
            CATPAW_PROFILE, "127.0.0.1", "/catpaw/callback", &[0],
            &[CATPAW_ORIGIN], CallbackKind::CatpawPassport,
        )),
        // 原生 Kiro login.rs/endpoints.rs 与公开 magpie-community/plugins 的两阶段 PKCE。
        // 门户 redirect 为根地址，专用接收器另认 /signin/callback 与 /oauth/callback。
        ("kiro", 0, KIRO_PORTAL_PROFILE) => Some(builtin_profile(
            KIRO_PORTAL_PROFILE, "localhost", "/signin/callback", KIRO_PORTS,
            &[KIRO_PORTAL_ORIGIN], CallbackKind::KiroPortal,
        )),
        ("kiro", 0, KIRO_AWS_PROFILE) => Some(builtin_profile(
            KIRO_AWS_PROFILE, "127.0.0.1", "/oauth/callback", KIRO_PORTS,
            KIRO_AWS_ORIGINS, CallbackKind::KiroAws,
        )),
        // 本仓原生Trae oauth/device/callback_server：无state、IPv4随机端口、固定/authorize。
        // 这里只批准本次准备和回调归属；兑换/身份/保存仍由后续独立门关闭。
        ("trae", 0, TRAE_PROFILE) => Some(builtin_profile(
            TRAE_PROFILE, "127.0.0.1", "/authorize", &[0],
            &[TRAE_AUTHORIZATION_ORIGIN], CallbackKind::TraeCode,
        )),
        _ => None,
    }
}

const LEGACY_BUILTIN_PROFILE_IDS: &[&str] = &[
    "autoclaw-intl.zai.v1",
    "autoclaw-intl.google.v1",
    CATPAW_PROFILE,
    KIRO_PORTAL_PROFILE,
    KIRO_AWS_PROFILE,
    TRAE_PROFILE,
];
const MAX_CUSTOM_PORTS: usize = 16;
const MAX_AUTHORIZATION_ORIGINS: usize = 48;

fn valid_custom_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(*byte, b'.' | b'_' | b'-'))
        && !LEGACY_BUILTIN_PROFILE_IDS.contains(&id)
}

fn valid_custom_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 256
        && !path.contains("//")
        && path.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte))
        && (path == "/" || path[1..].split('/').all(|part| !matches!(part, "" | "." | "..")))
}

fn valid_param_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        && !matches!(name, "__proto__" | "prototype" | "constructor")
}

fn valid_public_https_origin(origin: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin) else { return false; };
    let Some(host) = parsed.host_str() else { return false; };
    parsed.scheme() == "https"
        && parsed.port_or_known_default() == Some(443)
        && parsed.path() == "/"
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.origin().ascii_serialization() == origin
        && host != "localhost"
        && !host.ends_with(".localhost")
        && !host.ends_with(".local")
        && !host.ends_with(".internal")
        && !host.ends_with(".home.arpa")
        && host.parse::<std::net::IpAddr>().is_err()
        && host.contains('.')
}

impl Declaration {
    pub(crate) fn validate(&self, provider: &str) -> Result<(), String> {
        if self.methods.is_empty() || self.methods.len() > 16
            || self.methods.iter().any(|index| *index > 9_007_199_254_740_991)
            || self.methods.iter().collect::<std::collections::HashSet<_>>().len() != self.methods.len()
            || self.loopback_profiles.len() > 8
            || self.custom_loopback_profiles.len() > 8
            || self.authorization_origins.len() > MAX_AUTHORIZATION_ORIGINS
        { return Err("托管登录权限声明无效".into()); }
        let mut approved_origins: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut profiles: std::collections::HashSet<String> = std::collections::HashSet::new();
        for id in &self.loopback_profiles {
            if !profiles.insert(id.clone()) { return Err("托管登录回调配置重复".into()); }
            let profile = self.methods.iter().find_map(|index| approved(provider, *index, id))
                .ok_or_else(|| "托管登录回调配置尚未获主程序批准".to_string())?;
            approved_origins.extend(profile.origins);
        }
        for custom in &self.custom_loopback_profiles {
            if !valid_custom_id(&custom.id) || !profiles.insert(custom.id.clone()) {
                return Err("自定义本地回调配置标识无效或重复".into());
            }
            if !self.methods.contains(&custom.method) {
                return Err("自定义本地回调配置必须绑定已声明的登录方式索引".into());
            }
            if !matches!(custom.host.as_str(), "127.0.0.1" | "localhost") || !valid_custom_path(&custom.path) {
                return Err("自定义本地回调仅允许 127.0.0.1 或 localhost 及规范路径".into());
            }
            if custom.ports.is_empty() || custom.ports.len() > MAX_CUSTOM_PORTS {
                return Err(format!("自定义本地回调端口列表数量无效（1–{MAX_CUSTOM_PORTS} 个）"));
            }
            let mut seen_ports = std::collections::HashSet::new();
            for port in &custom.ports {
                if (*port != 0 && *port < 1024) || !seen_ports.insert(*port) {
                    return Err("自定义本地回调端口仅允许 0（随机高位端口）或 1024–65535 且不可重复".into());
                }
            }
            if custom.authorization_origins.is_empty() || custom.authorization_origins.len() > MAX_AUTHORIZATION_ORIGINS {
                return Err(format!("自定义本地回调必须声明 1–{MAX_AUTHORIZATION_ORIGINS} 个精确 HTTPS 授权来源"));
            }
            for origin in &custom.authorization_origins {
                if !valid_public_https_origin(origin) {
                    return Err("自定义本地回调的授权来源必须是公网精确 HTTPS 来源".into());
                }
                approved_origins.insert(origin.clone());
            }
            if !custom.require_state {
                if custom.state_param.is_some() {
                    return Err("自定义本地回调关闭 state 校验时不能同时声明 state_param".into());
                }
                if custom.ports != [0] {
                    return Err("自定义本地回调关闭 state 校验时必须仅使用随机本机端口（ports: [0]）".into());
                }
            }
            let state_param = custom.state_param.as_deref().unwrap_or("state");
            if custom.require_state && (!valid_param_name(state_param) || state_param == "error") {
                return Err("自定义本地回调的 state_param 无效".into());
            }
            let code_param = custom.code_param.as_deref().unwrap_or("code");
            if !valid_param_name(code_param) || code_param == "error" {
                return Err("自定义本地回调的 code_param 无效".into());
            }
            if custom.require_state && code_param == state_param {
                return Err("自定义本地回调的 code_param 与 state_param 不能同名".into());
            }
            if !custom.redirect_in_query && custom.redirect_param.is_some() {
                return Err("自定义本地回调关闭查询串回调地址校验时不能同时声明 redirect_param".into());
            }
            if custom.redirect_in_query {
                let redirect_param = custom.redirect_param.as_deref().unwrap_or("redirect_uri");
                if !valid_param_name(redirect_param) {
                    return Err("自定义本地回调的 redirect_param 无效".into());
                }
                if custom.require_state && redirect_param == state_param {
                    return Err("自定义本地回调的 redirect_param 与 state_param 不能同名".into());
                }
            }
        }
        let mut origins = std::collections::HashSet::new();
        for origin in &self.authorization_origins {
            let parsed = url::Url::parse(origin).map_err(|_| "托管授权页来源格式无效")?;
            if parsed.scheme() != "https" || parsed.port_or_known_default() != Some(443)
                || parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some()
                || !parsed.username().is_empty() || parsed.password().is_some()
                || parsed.origin().ascii_serialization() != *origin
                || !approved_origins.contains(origin.as_str()) || !origins.insert(origin)
            { return Err("托管授权页必须使用主程序批准的精确 HTTPS 来源".into()); }
        }
        Ok(())
    }

    pub(crate) fn profile(&self, provider: &str, method: u64, id: &str) -> Option<Profile> {
        if !self.methods.contains(&method) { return None; }
        if self.loopback_profiles.iter().any(|item| item == id) {
            let profile = approved(provider, method, id)?;
            let required_ok = if profile.callback == CallbackKind::KiroAws {
                KIRO_AWS_ORIGINS[..2].iter().all(|origin| self.authorization_origins.iter().any(|item| item.as_str() == *origin))
            } else {
                profile.origins.iter().all(|origin| self.authorization_origins.iter().any(|item| item == origin))
            };
            return required_ok.then_some(profile);
        }
        let custom = self.custom_loopback_profiles.iter().find(|item| item.id == id && item.method == method)?;
        let required_ok = self.authorization_origins.is_empty()
            || custom.authorization_origins.iter().all(|origin| self.authorization_origins.iter().any(|item| item == origin));
        required_ok.then(|| Profile {
            id: custom.id.clone(),
            host: custom.host.clone(),
            path: custom.path.clone(),
            ports: custom.ports.clone(),
            origins: custom.authorization_origins.clone(),
            callback: CallbackKind::GenericOAuthCode,
            generic: Some(custom.rule()),
        })
    }

    pub(crate) fn origins(&self, provider: &str, method: u64) -> Vec<String> {
        let mut origins: Vec<String> = Vec::new();
        for id in &self.loopback_profiles {
            if let Some(profile) = self.profile(provider, method, id) {
                for origin in profile.origins {
                    if self.authorization_origins.iter().any(|item| item == &origin)
                        && !origins.iter().any(|item| item == &origin) { origins.push(origin); }
                }
            }
        }
        for custom in &self.custom_loopback_profiles {
            if custom.method == method {
                if let Some(profile) = self.profile(provider, method, &custom.id) {
                    for origin in profile.origins {
                        if (self.authorization_origins.is_empty()
                            || self.authorization_origins.iter().any(|item| item == &origin))
                            && !origins.iter().any(|item| item == &origin) { origins.push(origin); }
                    }
                }
            }
        }
        origins
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_loopback_profile_supports_flexible_callback_options_and_enforces_guardrails() {
        let valid: Declaration = serde_json::from_value(json!({
            "methods": [0],
            "custom_loopback_profiles": [
                {
                    "id": "demo.stateless.v1",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/callback",
                    "ports": [0],
                    "authorization_origins": ["https://auth.example.com"],
                    "require_state": false,
                    "code_param": "ticket",
                    "redirect_in_query": false
                },
                {
                    "id": "demo.post.v1",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/post-cb",
                    "ports": [0],
                    "authorization_origins": ["https://auth.example.com"],
                    "callback_method": "post_form",
                    "state_param": "nonce",
                    "code_param": "token",
                    "redirect_param": "callback",
                    "allow_poll_completion": true
                }
            ]
        }))
        .expect("valid flexible custom profiles");
        valid.validate("demo-provider").expect("should validate");
        let p1 = valid.profile("demo-provider", 0, "demo.stateless.v1").expect("profile 1");
        assert_eq!(p1.origins, vec!["https://auth.example.com"]);
        let r1 = p1.generic.expect("rule 1");
        assert!(!r1.require_state && !r1.redirect_in_query && r1.code_param == "ticket");
        let p2 = valid.profile("demo-provider", 0, "demo.post.v1").expect("profile 2");
        let r2 = p2.generic.expect("rule 2");
        assert_eq!(r2.callback_method, CallbackMethod::PostForm);
        assert!(r2.allow_poll_completion && r2.state_param == "nonce" && r2.code_param == "token");
        assert_eq!(valid.origins("demo-provider", 0), vec!["https://auth.example.com"]);

        // 关闭 state 校验时禁止绑定固定端口（防 CSRF）
        let fixed_stateless: Declaration = serde_json::from_value(json!({
            "methods": [0],
            "custom_loopback_profiles": [{
                "id": "demo.bad-port.v1",
                "method": 0,
                "host": "127.0.0.1",
                "path": "/cb",
                "ports": [18432],
                "authorization_origins": ["https://auth.example.com"],
                "require_state": false
            }]
        }))
        .expect("deserialize");
        assert!(fixed_stateless.validate("demo-provider").is_err());

        // 互斥配置拦截：关闭 state 但仍声明 state_param / 关闭 redirect_in_query 但仍声明 redirect_param
        let bad_state_param: Declaration = serde_json::from_value(json!({
            "methods": [0],
            "custom_loopback_profiles": [{
                "id": "demo.bad-state.v1",
                "method": 0,
                "host": "127.0.0.1",
                "path": "/cb",
                "ports": [0],
                "authorization_origins": ["https://auth.example.com"],
                "require_state": false,
                "state_param": "s"
            }]
        }))
        .expect("deserialize");
        assert!(bad_state_param.validate("demo-provider").is_err());

        let bad_redirect_param: Declaration = serde_json::from_value(json!({
            "methods": [0],
            "custom_loopback_profiles": [{
                "id": "demo.bad-redir.v1",
                "method": 0,
                "host": "127.0.0.1",
                "path": "/cb",
                "ports": [0],
                "authorization_origins": ["https://auth.example.com"],
                "redirect_in_query": false,
                "redirect_param": "next"
            }]
        }))
        .expect("deserialize");
        assert!(bad_redirect_param.validate("demo-provider").is_err());
    }

    #[test]
    fn custom_loopback_allows_migrated_v2_ids_ten_ports_and_blocks_legacy_collisions() {
        let valid: Declaration = serde_json::from_value(json!({
            "methods": [0],
            "custom_loopback_profiles": [
                {
                    "id": "trae.pkce.v2",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/authorize",
                    "ports": [0],
                    "authorization_origins": ["https://www.trae.cn"]
                },
                {
                    "id": "kiro.aws.v2",
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/oauth/callback",
                    "ports": [3128, 4649, 6588, 8008, 9091, 49153, 50153, 51153, 52153, 53153],
                    "authorization_origins": [
                        "https://oidc.us-east-1.amazonaws.com",
                        "https://oidc.eu-central-1.amazonaws.com",
                        "https://oidc.ap-northeast-1.amazonaws.com",
                        "https://oidc.ap-southeast-1.amazonaws.com",
                        "https://oidc.us-west-2.amazonaws.com"
                    ]
                }
            ]
        }))
        .expect("deserialize v2 profiles");
        valid.validate("any-provider").expect("v2 ids and 10 ports should validate");

        for legacy in LEGACY_BUILTIN_PROFILE_IDS {
            let collides: Declaration = serde_json::from_value(json!({
                "methods": [0],
                "custom_loopback_profiles": [{
                    "id": legacy,
                    "method": 0,
                    "host": "127.0.0.1",
                    "path": "/cb",
                    "ports": [0],
                    "authorization_origins": ["https://auth.example.com"]
                }]
            }))
            .expect("deserialize collision");
            assert!(collides.validate("any-provider").is_err(), "{legacy} should be rejected");
        }
    }
}
