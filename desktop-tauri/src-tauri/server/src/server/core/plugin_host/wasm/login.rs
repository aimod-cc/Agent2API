use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use agent2api_provider_protocol as proto;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Prompt {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub options: Vec<OptionItem>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptionItem { pub value: String, pub label: String }

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interaction {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub fields: Vec<Prompt>,
    #[serde(default)]
    pub captcha: Option<Captcha>,
    #[serde(default)]
    pub qr: Option<Qr>,
}

#[derive(Clone, Serialize)]
#[serde(untagged)]
pub(crate) enum Captcha {
    Geetest(Geetest),
    Alicom4(Alicom4),
    Aliyun(Aliyun),
    Tcaptcha(Tcaptcha),
    Geetest4(Geetest4),
    Yidun(Yidun),
    Dingxiang(Dingxiang),
    Turnstile(Turnstile),
    Recaptcha(Recaptcha),
    Hcaptcha(Hcaptcha),
}

impl<'de> Deserialize<'de> for Captcha {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(serde::de::Error::custom("captcha must be an object"));
        };
        let engine = object.get("engine").and_then(Value::as_str);
        match engine {
            None => serde_json::from_value(value).map(Self::Geetest).map_err(serde::de::Error::custom),
            Some("geetest") => {
                let mut cloned = object.clone();
                cloned.remove("engine");
                serde_json::from_value(Value::Object(cloned)).map(Self::Geetest).map_err(serde::de::Error::custom)
            }
            Some("alicom4") => serde_json::from_value(value).map(Self::Alicom4).map_err(serde::de::Error::custom),
            Some("aliyun") => serde_json::from_value(value).map(Self::Aliyun).map_err(serde::de::Error::custom),
            Some("tcaptcha") => serde_json::from_value(value).map(Self::Tcaptcha).map_err(serde::de::Error::custom),
            Some("geetest4") => serde_json::from_value(value).map(Self::Geetest4).map_err(serde::de::Error::custom),
            Some("yidun") => serde_json::from_value(value).map(Self::Yidun).map_err(serde::de::Error::custom),
            Some("dingxiang") => serde_json::from_value(value).map(Self::Dingxiang).map_err(serde::de::Error::custom),
            Some("turnstile") => serde_json::from_value(value).map(Self::Turnstile).map_err(serde::de::Error::custom),
            Some("recaptcha") => serde_json::from_value(value).map(Self::Recaptcha).map_err(serde::de::Error::custom),
            Some("hcaptcha") => serde_json::from_value(value).map(Self::Hcaptcha).map_err(serde::de::Error::custom),
            Some(_) => Err(serde::de::Error::custom("unsupported captcha engine")),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tcaptcha {
    pub engine: String,
    #[serde(rename = "appId")]
    pub app_id: String,
    #[serde(default, rename = "aidEncrypted", skip_serializing_if = "Option::is_none")]
    pub aid_encrypted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Geetest4 {
    pub engine: String,
    #[serde(rename = "captchaId")]
    pub captcha_id: String,
    #[serde(default, rename = "riskType", skip_serializing_if = "Option::is_none")]
    pub risk_type: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Yidun {
    pub engine: String,
    #[serde(rename = "captchaId")]
    pub captcha_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dingxiang {
    pub engine: String,
    #[serde(rename = "appId")]
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Turnstile {
    pub engine: String,
    #[serde(rename = "siteKey")]
    pub site_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, rename = "cData", skip_serializing_if = "Option::is_none")]
    pub c_data: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recaptcha {
    pub engine: String,
    #[serde(rename = "siteKey")]
    pub site_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hcaptcha {
    pub engine: String,
    #[serde(rename = "siteKey")]
    pub site_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Aliyun {
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub prefix: String,
    #[serde(rename = "sceneId")]
    pub scene_id: String,
    pub region: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Alicom4 {
    pub engine: String,
    #[serde(rename = "captchaId")]
    pub captcha_id: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Qr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, rename = "imageDataUrl", skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
    #[serde(rename = "expiresAt")]
    pub expires_at: i64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Geetest {
    pub gt: String,
    pub challenge: String,
    pub success: bool,
    pub new_captcha: bool,
}

#[derive(Default)]
pub(super) struct Interactions {
    pending: Mutex<HashMap<String, Interaction>>,
}

impl Interactions {
    pub fn remove(&self, flow: &str) {
        if let Ok(mut pending) = self.pending.lock() { pending.remove(flow); }
    }
    pub fn remember(&self, flow: &str, value: &Value, options: &super::manifest::Options) -> Result<(), proto::WireError> {
        let Some(value) = value.get("interaction").filter(|value| !value.is_null()) else {
            if value.get("interaction").is_some() || value["state"] == "done" || value["state"] == "failed" { self.remove(flow); }
            return Ok(());
        };
        if !options.allows("login.interaction.v1") { return Err(super::error("插件未声明交互式登录能力")); }
        let interaction: Interaction = serde_json::from_value(value.clone()).map_err(|_| super::errors::protocol())?;
        if interaction.id.is_empty() || interaction.id.len() > 128 || interaction.id.contains('\0') || interaction.title.len() > 256
            || interaction.message.len() > 8192 || interaction.fields.len() > 16 {
            return Err(super::error("登录交互声明超过限制"));
        }
        let mut keys = std::collections::HashSet::new();
        for field in &interaction.fields {
            if field.key.is_empty() || field.key.len() > 64 || !field.key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                || matches!(field.key.as_str(), "__proto__" | "constructor" | "prototype") || !keys.insert(&field.key)
                || !matches!(field.kind.as_str(), "text" | "select") || field.label.len() > 256
                || field.options.len() > 64 || field.kind == "select" && field.options.is_empty()
                || field.options.iter().any(|item| item.value.len() > 1024 || item.label.len() > 256) {
                return Err(super::error("登录交互字段无效"));
            }
        }
        match &interaction.captcha {
            Some(Captcha::Geetest(captcha)) => {
                if !options.allows("login.captcha.geetest.v1") || captcha.gt.is_empty() || captcha.gt.len() > 128
                    || captcha.challenge.is_empty() || captcha.challenge.len() > 256 { return Err(super::error("登录验证码声明无效")); }
            }
            Some(Captcha::Alicom4(captcha)) => {
                if !options.allows("login.captcha.alicom4.v1")
                    || captcha.engine != "alicom4"
                    || !crate::server::core::login::sms::valid_alicom4_captcha_id(&captcha.captcha_id)
                {
                    return Err(super::error("登录验证码声明无效"));
                }
            }
            Some(Captcha::Aliyun(captcha)) => {
                if !options.allows("login.captcha.aliyun.v1")
                    || captcha.engine != "aliyun"
                    || !crate::server::core::login::sms::valid_aliyun_config(
                        captcha.protocol.as_deref(),
                        &captcha.prefix,
                        &captcha.scene_id,
                        &captcha.region,
                    )
                {
                    return Err(super::error("阿里云登录验证码声明无效"));
                }
            }
            Some(Captcha::Tcaptcha(captcha)) => {
                if !options.allows("login.captcha.tcaptcha.v1")
                    || captcha.engine != "tcaptcha"
                    || !crate::server::core::login::sms::valid_tcaptcha_config(
                        &captcha.app_id,
                        captcha.aid_encrypted.as_deref(),
                        captcha.region.as_deref(),
                    )
                {
                    return Err(super::error("腾讯登录验证码声明无效"));
                }
            }
            Some(Captcha::Geetest4(captcha)) => {
                if !options.allows("login.captcha.geetest4.v1")
                    || captcha.engine != "geetest4"
                    || !crate::server::core::login::sms::valid_geetest4_config(
                        &captcha.captcha_id,
                        captcha.risk_type.as_deref(),
                    )
                {
                    return Err(super::error("极验四代登录验证码声明无效"));
                }
            }
            Some(Captcha::Yidun(captcha)) => {
                if !options.allows("login.captcha.yidun.v1")
                    || captcha.engine != "yidun"
                    || !crate::server::core::login::sms::valid_yidun_config(
                        &captcha.captcha_id,
                        captcha.mode.as_deref(),
                    )
                {
                    return Err(super::error("网易易盾登录验证码声明无效"));
                }
            }
            Some(Captcha::Dingxiang(captcha)) => {
                if !options.allows("login.captcha.dingxiang.v1")
                    || captcha.engine != "dingxiang"
                    || !crate::server::core::login::sms::valid_dingxiang_config(
                        &captcha.app_id,
                        captcha.style.as_deref(),
                    )
                {
                    return Err(super::error("顶象登录验证码声明无效"));
                }
            }
            Some(Captcha::Turnstile(captcha)) => {
                if !options.allows("login.captcha.turnstile.v1")
                    || captcha.engine != "turnstile"
                    || !crate::server::core::login::sms::valid_turnstile_config(
                        &captcha.site_key,
                        captcha.action.as_deref(),
                        captcha.c_data.as_deref(),
                    )
                {
                    return Err(super::error("Turnstile 登录验证码声明无效"));
                }
            }
            Some(Captcha::Recaptcha(captcha)) => {
                if !options.allows("login.captcha.recaptcha.v1")
                    || captcha.engine != "recaptcha"
                    || !crate::server::core::login::sms::valid_recaptcha_config(
                        &captcha.site_key,
                        captcha.mirror.as_deref(),
                        captcha.size.as_deref(),
                    )
                {
                    return Err(super::error("reCAPTCHA 登录验证码声明无效"));
                }
            }
            Some(Captcha::Hcaptcha(captcha)) => {
                if !options.allows("login.captcha.hcaptcha.v1")
                    || captcha.engine != "hcaptcha"
                    || !crate::server::core::login::sms::valid_hcaptcha_config(
                        &captcha.site_key,
                        captcha.size.as_deref(),
                    )
                {
                    return Err(super::error("hCaptcha 登录验证码声明无效"));
                }
            }
            None => {}
        }
        if let Some(qr) = &interaction.qr {
            validate_qr(qr, options)?;
        }
        if interaction.captcha.is_some() && !interaction.fields.iter().all(|field| field.key != "captcha") {
            return Err(super::error("登录输入字段不能与验证码结果重名"));
        }
        let mut pending = self.pending.lock().map_err(|_| super::error("登录交互不可用"))?;
        if pending.len() >= 64 && !pending.contains_key(flow) { return Err(super::error("登录交互数量超过上限")); }
        pending.insert(flow.into(), interaction);
        Ok(())
    }
    pub fn accepted(&self, flow: &str, value: &Value) {
        if let Ok(mut pending) = self.pending.lock() {
            if pending.get(flow).is_some_and(|interaction| value["interaction"].as_str() == Some(interaction.id.as_str())) {
                pending.remove(flow);
            }
        }
    }

    pub fn snapshot(&self, flow: &str) -> Option<Value> {
        self.pending.lock().ok()?.get(flow).and_then(|interaction| serde_json::to_value(interaction).ok())
    }
    pub fn check(&self, flow: &str, params: &Value) -> Result<(), proto::WireError> {
        let guard = self.pending.lock().map_err(|_| super::error("登录交互不可用"))?;
        let interaction = guard.get(flow).ok_or_else(|| super::error("登录交互已过期"))?;
        if params["interaction"].as_str() != Some(interaction.id.as_str()) { return Err(super::error("登录步骤已变化，请重新读取")); }
        let inputs: BTreeMap<String, String> = serde_json::from_value(params["inputs"].clone()).map_err(|_| super::error("登录输入必须是文本字段"))?;
        if inputs.iter().any(|(key, value)| value.len() > 8192 || !interaction.fields.iter().any(|field| &field.key == key)) {
            return Err(super::error("登录输入包含未申报字段或超过限制"));
        }
        for field in &interaction.fields {
            let value = inputs.get(&field.key).map(String::as_str).unwrap_or("");
            if !field.optional && value.trim().is_empty() || field.kind == "select" && !value.is_empty()
                && !field.options.iter().any(|option| option.value == value) { return Err(super::error("请完整填写当前登录步骤")); }
        }
        match &interaction.captcha {
            Some(Captcha::Geetest(captcha)) => {
                let reply = &params["captcha"];
                if reply["geetest_challenge"].as_str().is_none_or(|value| value.is_empty() || value.len() > 512 || !value.starts_with(&captcha.challenge))
                    || ["geetest_validate", "geetest_seccode"].iter().any(|key| reply[*key].as_str().is_none_or(|value| value.is_empty() || value.len() > 1024)) {
                    return Err(super::error("请完成当前步骤的人机验证"));
                }
            }
            Some(Captcha::Alicom4(_)) => {
                if !crate::server::core::login::sms::check_alicom4_response(&params["captcha"]) {
                    return Err(super::error("请完成当前步骤的人机验证"));
                }
            }
            Some(Captcha::Aliyun(_)) => {
                if !crate::server::core::login::sms::check_aliyun_response(&params["captcha"]) {
                    return Err(super::error("请完成当前步骤的阿里云人机验证"));
                }
            }
            Some(Captcha::Tcaptcha(_)) => {
                if !crate::server::core::login::sms::check_tcaptcha_response(&params["captcha"]) {
                    return Err(super::error("请完成当前步骤的腾讯人机验证"));
                }
            }
            Some(Captcha::Geetest4(_)) => {
                if !crate::server::core::login::sms::check_geetest4_response(&params["captcha"]) {
                    return Err(super::error("请完成当前步骤的极验四代人机验证"));
                }
            }
            Some(Captcha::Yidun(_)) => {
                if !crate::server::core::login::sms::check_yidun_response(&params["captcha"]) {
                    return Err(super::error("请完成当前步骤的网易易盾人机验证"));
                }
            }
            Some(Captcha::Dingxiang(_)) => {
                if !crate::server::core::login::sms::check_token_response(&params["captcha"], 4096) {
                    return Err(super::error("请完成当前步骤的顶象人机验证"));
                }
            }
            Some(Captcha::Turnstile(_)) => {
                if !crate::server::core::login::sms::check_token_response(&params["captcha"], 4096) {
                    return Err(super::error("请完成当前步骤的 Turnstile 人机验证"));
                }
            }
            Some(Captcha::Recaptcha(_)) => {
                if !crate::server::core::login::sms::check_token_response(&params["captcha"], 8192) {
                    return Err(super::error("请完成当前步骤的 reCAPTCHA 人机验证"));
                }
            }
            Some(Captcha::Hcaptcha(_)) => {
                if !crate::server::core::login::sms::check_token_response(&params["captcha"], 8192) {
                    return Err(super::error("请完成当前步骤的 hCaptcha 人机验证"));
                }
            }
            None if params.get("captcha").is_some_and(|value| !value.is_null()) => return Err(super::error("当前步骤不接受验证码结果")),
            None => {}
        }
        Ok(())
    }
}

const MAX_QR_IMAGE_BYTES: usize = 128 * 1024;
const MAX_QR_TEXT_BYTES: usize = 450;

fn validate_qr(qr: &Qr, options: &super::manifest::Options) -> Result<(), proto::WireError> {
    let now = crate::server::logging::now_ms();
    if qr.expires_at <= now || qr.expires_at > now.saturating_add(900_000) {
        return Err(super::error("登录二维码有效期无效"));
    }
    let sources = usize::from(qr.url.is_some())
        + usize::from(qr.text.is_some())
        + usize::from(qr.image_data_url.is_some());
    if sources != 1 {
        return Err(super::error("登录二维码必须且只能指定 url、text 或 imageDataUrl 中的一项"));
    }
    if let Some(text) = &qr.text {
        if text.trim().is_empty() || text.len() > MAX_QR_TEXT_BYTES || text.chars().any(char::is_control) {
            return Err(super::error("登录二维码扫码文本无效或超过 450 字节上限"));
        }
        return Ok(());
    }
    if let Some(data_url) = &qr.image_data_url {
        let Some((header, encoded)) = data_url.split_once(',') else {
            return Err(super::error("登录二维码图片格式无效"));
        };
        let expected_magic: &[u8] = match header {
            "data:image/png;base64" => b"\x89PNG\r\n\x1a\n",
            "data:image/jpeg;base64" => b"\xff\xd8\xff",
            "data:image/webp;base64" => b"RIFF",
            _ => return Err(super::error("登录二维码内联图片仅支持 PNG、JPEG 或 WebP")),
        };
        if encoded.is_empty() || encoded.len() > MAX_QR_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(super::error("登录二维码内联图片超过 128 KiB 上限"));
        }
        let decoded = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
            .map_err(|_| super::error("登录二维码内联图片编码无效"))?;
        let magic_ok = decoded.len() <= MAX_QR_IMAGE_BYTES
            && decoded.starts_with(expected_magic)
            && (header != "data:image/webp;base64" || decoded.get(8..12) == Some(b"WEBP"));
        if !magic_ok {
            return Err(super::error("登录二维码内联图片内容与声明类型不符"));
        }
        return Ok(());
    }
    let raw_url = qr.url.as_deref().unwrap_or("");
    let url = url::Url::parse(raw_url).map_err(|_| super::error("登录二维码地址无效"))?;
    let origin = url.origin().ascii_serialization();
    let allowed_origin = options.manifest.origins.contains(&origin)
        || url.host_str() == Some("mp.weixin.qq.com");
    if raw_url.len() > 8192
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !allowed_origin
    {
        return Err(super::error("登录二维码图片地址必须为已授权 HTTPS 来源或微信官方二维码域"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interaction_captcha_deserializes_all_engines_without_ambiguity() {
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "gt": "g1", "challenge": "c1", "success": true, "new_captcha": true
            })).unwrap(),
            Captcha::Geetest(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "alicom4", "captchaId": "id_1"
            })).unwrap(),
            Captcha::Alicom4(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "geetest4", "captchaId": "id_2", "riskType": "slide"
            })).unwrap(),
            Captcha::Geetest4(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "tcaptcha", "appId": "190012345", "region": "global"
            })).unwrap(),
            Captcha::Tcaptcha(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "yidun", "captchaId": "yd_1", "mode": "popup"
            })).unwrap(),
            Captcha::Yidun(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "dingxiang", "appId": "dx_1", "style": "embed"
            })).unwrap(),
            Captcha::Dingxiang(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "turnstile", "siteKey": "0x4AAA"
            })).unwrap(),
            Captcha::Turnstile(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "recaptcha", "siteKey": "6Lc_1", "mirror": "recaptcha.net"
            })).unwrap(),
            Captcha::Recaptcha(_)
        ));
        assert!(matches!(
            serde_json::from_value::<Captcha>(json!({
                "engine": "hcaptcha", "siteKey": "10000000-ffff-ffff-ffff-000000000001"
            })).unwrap(),
            Captcha::Hcaptcha(_)
        ));
    }
}
