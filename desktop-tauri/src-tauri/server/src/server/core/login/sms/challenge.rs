use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::errors::GatewayError;

pub(crate) const ALICOM4_CODAR_CAPTCHA_ID: &str = "bb7f810ecc9f6d21dcf72bcae120c8c5";

fn valid_id_token(id: &str, max_len: usize) -> bool {
    !id.is_empty()
        && id.len() <= max_len
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_compact_text(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && !value.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

fn valid_non_control_text(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value == value.trim()
        && !value.chars().any(char::is_control)
}

pub(crate) fn valid_alicom4_captcha_id(id: &str) -> bool {
    valid_id_token(id, 128)
}

pub(crate) fn valid_aliyun_config(protocol: Option<&str>, prefix: &str, scene_id: &str, region: &str) -> bool {
    protocol.is_none_or(|value| matches!(value, "v2" | "v3"))
        && valid_compact_text(prefix, 256)
        && valid_compact_text(scene_id, 256)
        && valid_compact_text(region, 32)
}

pub(crate) fn valid_tcaptcha_config(app_id: &str, aid_encrypted: Option<&str>, region: Option<&str>) -> bool {
    valid_id_token(app_id, 64)
        && aid_encrypted.is_none_or(|value| valid_compact_text(value, 2048))
        && region.is_none_or(|value| matches!(value, "cn" | "global"))
}

pub(crate) fn valid_geetest4_config(captcha_id: &str, risk_type: Option<&str>) -> bool {
    valid_id_token(captcha_id, 128)
        && risk_type.is_none_or(|value| matches!(value, "slide" | "word" | "icon" | "space" | "ai" | "match"))
}

pub(crate) fn valid_yidun_config(captcha_id: &str, mode: Option<&str>) -> bool {
    valid_id_token(captcha_id, 128)
        && mode.is_none_or(|value| matches!(value, "popup" | "embed" | "float" | "bind"))
}

pub(crate) fn valid_dingxiang_config(app_id: &str, style: Option<&str>) -> bool {
    valid_id_token(app_id, 128)
        && style.is_none_or(|value| matches!(value, "popup" | "embed" | "inline" | "oneclick"))
}

pub(crate) fn valid_turnstile_config(site_key: &str, action: Option<&str>, c_data: Option<&str>) -> bool {
    valid_id_token(site_key, 256)
        && action.is_none_or(|value| valid_id_token(value, 64))
        && c_data.is_none_or(|value| valid_id_token(value, 255))
}

pub(crate) fn valid_recaptcha_config(site_key: &str, mirror: Option<&str>, size: Option<&str>) -> bool {
    valid_id_token(site_key, 256)
        && mirror.is_none_or(|value| matches!(value, "recaptcha.net" | "google"))
        && size.is_none_or(|value| matches!(value, "normal" | "compact"))
}

pub(crate) fn valid_hcaptcha_config(site_key: &str, size: Option<&str>) -> bool {
    valid_id_token(site_key, 256)
        && size.is_none_or(|value| matches!(value, "normal" | "compact"))
}

pub(crate) fn check_aliyun_response(value: &Value) -> bool {
    let Some(reply) = value.as_object() else { return false; };
    reply.len() == 2
        && reply.get("engine").and_then(Value::as_str) == Some("aliyun")
        && reply.get("param").and_then(Value::as_str).is_some_and(|param| valid_non_control_text(param, 32 * 1024))
}

pub(crate) fn check_alicom4_response(value: &Value) -> bool {
    let Some(reply) = value.as_object() else { return false; };
    let keys = ["lot_number", "captcha_output", "pass_token", "gen_time"];
    reply.len() == keys.len()
        && reply.iter().all(|(key, value)| {
            keys.contains(&key.as_str())
                && value.as_str().is_some_and(|text| {
                    !text.is_empty() && text.len() <= 8192 && !text.chars().any(char::is_control)
                })
        })
}

pub(crate) fn check_geetest4_response(value: &Value) -> bool {
    check_alicom4_response(value)
}

pub(crate) fn check_tcaptcha_response(value: &Value) -> bool {
    let Some(reply) = value.as_object() else { return false; };
    reply.len() == 2
        && reply.get("ticket").and_then(Value::as_str).is_some_and(|text| valid_non_control_text(text, 4096))
        && reply.get("randstr").and_then(Value::as_str).is_some_and(|text| valid_non_control_text(text, 256))
}

pub(crate) fn check_yidun_response(value: &Value) -> bool {
    let Some(reply) = value.as_object() else { return false; };
    let valid_keys = reply.keys().all(|key| matches!(key.as_str(), "validate" | "token"));
    let validate_ok = reply
        .get("validate")
        .and_then(Value::as_str)
        .is_some_and(|text| valid_non_control_text(text, 4096));
    let token_ok = reply
        .get("token")
        .is_none_or(|raw| raw.as_str().is_some_and(|text| valid_non_control_text(text, 2048)));
    valid_keys && validate_ok && token_ok
}

pub(crate) fn check_token_response(value: &Value, max_len: usize) -> bool {
    let Some(reply) = value.as_object() else { return false; };
    reply.len() == 1
        && reply
            .get("token")
            .and_then(Value::as_str)
            .is_some_and(|text| valid_non_control_text(text, max_len))
}

pub(crate) fn captcha_type_allowed(kind: &str, mut has: impl FnMut(&str) -> bool) -> bool {
    match kind {
        "geetest" => has("login.captcha.geetest.v1"),
        "alicom4" => has("login.sms.alicom4.v1") || has("login.captcha.alicom4.v1"),
        "aliyun" => has("login.captcha.aliyun.v1"),
        "tcaptcha" => has("login.captcha.tcaptcha.v1"),
        "geetest4" => has("login.captcha.geetest4.v1"),
        "yidun" => has("login.captcha.yidun.v1"),
        "dingxiang" => has("login.captcha.dingxiang.v1"),
        "turnstile" => has("login.captcha.turnstile.v1"),
        "recaptcha" => has("login.captcha.recaptcha.v1"),
        "hcaptcha" => has("login.captcha.hcaptcha.v1"),
        _ => false,
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Challenge {
    Geetest { gt: String, challenge: String, success: bool, new_captcha: bool },
    Alicom4 { #[serde(rename = "captchaId")] captcha_id: String },
    Aliyun {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<String>,
        prefix: String,
        #[serde(rename = "sceneId")]
        scene_id: String,
        region: String,
    },
    Tcaptcha {
        #[serde(rename = "appId")]
        app_id: String,
        #[serde(default, rename = "aidEncrypted", skip_serializing_if = "Option::is_none")]
        aid_encrypted: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
    },
    Geetest4 {
        #[serde(rename = "captchaId")]
        captcha_id: String,
        #[serde(default, rename = "riskType", skip_serializing_if = "Option::is_none")]
        risk_type: Option<String>,
    },
    Yidun {
        #[serde(rename = "captchaId")]
        captcha_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    Dingxiang {
        #[serde(rename = "appId")]
        app_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<String>,
    },
    Turnstile {
        #[serde(rename = "siteKey")]
        site_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, rename = "cData", skip_serializing_if = "Option::is_none")]
        c_data: Option<String>,
    },
    Recaptcha {
        #[serde(rename = "siteKey")]
        site_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mirror: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
    },
    Hcaptcha {
        #[serde(rename = "siteKey")]
        site_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
    },
    External { url: String },
}

impl Challenge {
    pub fn supports_initial(&self) -> bool {
        !matches!(self, Self::Geetest { .. } | Self::External { .. })
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Geetest { .. } => "geetest",
            Self::Alicom4 { .. } => "alicom4",
            Self::Aliyun { .. } => "aliyun",
            Self::Tcaptcha { .. } => "tcaptcha",
            Self::Geetest4 { .. } => "geetest4",
            Self::Yidun { .. } => "yidun",
            Self::Dingxiang { .. } => "dingxiang",
            Self::Turnstile { .. } => "turnstile",
            Self::Recaptcha { .. } => "recaptcha",
            Self::Hcaptcha { .. } => "hcaptcha",
            Self::External { .. } => "external",
        }
    }

    pub fn allowed_by(&self, has: impl FnMut(&str) -> bool) -> bool {
        captcha_type_allowed(self.kind_name(), has)
    }

    pub fn validate(&self) -> Result<(), GatewayError> {
        let valid = match self {
            Self::Geetest { gt, challenge, .. } => !gt.is_empty() && gt.len() <= 128
                && !challenge.is_empty() && challenge.len() <= 256,
            Self::Alicom4 { captcha_id } => valid_alicom4_captcha_id(captcha_id),
            Self::Aliyun { protocol, prefix, scene_id, region } => {
                valid_aliyun_config(protocol.as_deref(), prefix, scene_id, region)
            }
            Self::Tcaptcha { app_id, aid_encrypted, region } => {
                valid_tcaptcha_config(app_id, aid_encrypted.as_deref(), region.as_deref())
            }
            Self::Geetest4 { captcha_id, risk_type } => {
                valid_geetest4_config(captcha_id, risk_type.as_deref())
            }
            Self::Yidun { captcha_id, mode } => valid_yidun_config(captcha_id, mode.as_deref()),
            Self::Dingxiang { app_id, style } => valid_dingxiang_config(app_id, style.as_deref()),
            Self::Turnstile { site_key, action, c_data } => {
                valid_turnstile_config(site_key, action.as_deref(), c_data.as_deref())
            }
            Self::Recaptcha { site_key, mirror, size } => {
                valid_recaptcha_config(site_key, mirror.as_deref(), size.as_deref())
            }
            Self::Hcaptcha { site_key, size } => valid_hcaptcha_config(site_key, size.as_deref()),
            Self::External { url } => url.len() <= 8192 && !url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
                && url::Url::parse(url).is_ok_and(|url|
                url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty()
                    && url.password().is_none()),
        };
        if valid { Ok(()) } else { Err(GatewayError::with_status(502, "插件返回的人机验证信息无效")) }
    }

    pub fn check(&self, value: &Value) -> Result<(), GatewayError> {
        let valid = match self {
            Self::External { .. } => value.is_null(),
            Self::Alicom4 { .. } => check_alicom4_response(value),
            Self::Geetest4 { .. } => check_geetest4_response(value),
            Self::Aliyun { .. } => check_aliyun_response(value),
            Self::Tcaptcha { .. } => check_tcaptcha_response(value),
            Self::Yidun { .. } => check_yidun_response(value),
            Self::Dingxiang { .. } => check_token_response(value, 4096),
            Self::Turnstile { .. } => check_token_response(value, 4096),
            Self::Recaptcha { .. } => check_token_response(value, 8192),
            Self::Hcaptcha { .. } => check_token_response(value, 8192),
            Self::Geetest { challenge, .. } => value["geetest_challenge"].as_str().is_some_and(|text|
                !text.is_empty() && text.len() <= 512 && text.starts_with(challenge))
                && ["geetest_validate", "geetest_seccode"].iter().all(|key|
                    value[*key].as_str().is_some_and(|text| !text.is_empty() && text.len() <= 1024))
                && value.as_object().is_some_and(|object| object.len() == 3),
        };
        if valid { Ok(()) } else { Err(GatewayError::bad_request("请完成当前步骤的人机验证")) }
    }
}
