//! Trae 换码/GetUserInfo的严格读数：根业务码显式0、全层重复字段拒绝。
//! 只解析已证Result/字段，不递归找token/UID、不从回调或JWT制造身份。

use std::collections::BTreeSet;
use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use zeroize::{Zeroize, Zeroizing};

use super::{context::Variant, network::Kind};
use crate::server::{errors::GatewayError, logging};

pub(super) struct SecretJson(Value);
impl SecretJson {
    pub(super) fn new(value: Value) -> Self {
        Self(value)
    }
    pub(super) fn value(&self) -> &Value {
        &self.0
    }
    pub(super) fn value_mut(&mut self) -> &mut Value {
        &mut self.0
    }
    pub(super) fn into_value(mut self) -> Value {
        std::mem::take(&mut self.0)
    }
}
impl Drop for SecretJson {
    fn drop(&mut self) {
        erase(&mut self.0);
    }
}

pub(super) fn erase(value: &mut Value) {
    match value {
        Value::String(text) => text.zeroize(),
        Value::Object(fields) => {
            for child in fields.values_mut() {
                erase(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                erase(child);
            }
        }
        _ => {}
    }
}

pub(super) fn valid_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 16384
        && text.is_ascii()
        && !text
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
}

pub(super) struct Tokens {
    pub(super) access: Zeroizing<String>,
    pub(super) refresh: Option<Zeroizing<String>>,
    pub(super) expires_at: Option<i64>,
    pub(super) uid_hint: Option<String>,
}

pub(super) struct Profile {
    pub(super) uid: String,
    pub(super) nickname: Option<String>,
    pub(super) enterprise: Option<String>,
}

/// 仅提取脱敏后的数值业务码供日志/诊断使用；不返回任何字符串原文，并自动清零解析缓冲。
pub(super) fn sanitized_biz_code(bytes: &[u8]) -> Option<i64> {
    let value = SecretJson::new(serde_json::from_slice::<Value>(bytes).ok()?);
    let root = value.value().as_object()?;
    for field in ["Code", "code"] {
        if let Some(code) = root
            .get(field)
            .filter(|value| !value.is_null())
            .and_then(integer)
            .filter(|code| *code != 0)
        {
            return Some(code);
        }
    }
    for container in ["Result", "result"] {
        if let Some(fields) = root.get(container).and_then(Value::as_object) {
            for field in ["Code", "code"] {
                if let Some(code) = fields
                    .get(field)
                    .filter(|value| !value.is_null())
                    .and_then(integer)
                    .filter(|code| *code != 0)
                {
                    return Some(code);
                }
            }
        }
    }
    if let Some(error) = root
        .get("ResponseMetadata")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("Error"))
        .and_then(Value::as_object)
    {
        for field in ["CodeN", "Code", "code"] {
            if let Some(code) = error.get(field).and_then(integer).filter(|code| *code != 0) {
                return Some(code);
            }
        }
    }
    None
}

fn log_and_error(kind: Kind, detail: &str, biz_code: Option<i64>) -> GatewayError {
    logging::log("[Login][Trae]", &format!("{} {detail}", kind.stage()));
    kind.error_with_detail(detail).with_optional_code(biz_code)
}

pub(super) fn decode(bytes: &[u8], kind: Kind) -> Result<SecretJson, GatewayError> {
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    Shape { depth: 0 }
        .deserialize(&mut decoder)
        .map_err(|_| log_and_error(kind, "上游响应 JSON 结构无效", None))?;
    decoder
        .end()
        .map_err(|_| log_and_error(kind, "上游响应包含多余尾部数据", None))?;
    let value = SecretJson::new(
        serde_json::from_slice(bytes)
            .map_err(|_| log_and_error(kind, "上游响应 JSON 解析失败", None))?,
    );
    business(value.value(), kind)?;
    Ok(value)
}

fn business(value: &Value, kind: Kind) -> Result<(), GatewayError> {
    let root = value
        .as_object()
        .ok_or_else(|| log_and_error(kind, "上游响应不是 JSON 对象", None))?;
    let mut code = None;
    for field in ["Code", "code"] {
        if let Some(value) = root.get(field).filter(|value| !value.is_null()) {
            let next = integer(value)
                .ok_or_else(|| log_and_error(kind, "上游响应业务码格式无效", None))?;
            if next != 0 || code.is_some_and(|old| old != next) {
                return Err(log_and_error(
                    kind,
                    &format!("上游返回业务码 {next}"),
                    Some(next),
                ));
            }
            code = Some(next);
        }
    }
    if code.is_some_and(|code| code != 0)
        || (code.is_none()
            && !root.contains_key("Result")
            && !root.contains_key("result")
            && !root.contains_key("ResponseMetadata"))
    {
        return Err(log_and_error(kind, "上游响应缺少有效业务信封", code));
    }
    for field in ["success", "Success"] {
        if root
            .get(field)
            .filter(|value| !value.is_null())
            .is_some_and(|value| value != &Value::Bool(true))
        {
            return Err(log_and_error(kind, "上游返回失败状态标记", code));
        }
    }
    for field in ["error", "Error", "__Message.error", "upstreamCode"] {
        if root.get(field).is_some_and(|value| {
            !value.is_null() && value != &Value::Bool(false) && value.as_str() != Some("")
        }) {
            return Err(log_and_error(kind, "上游返回错误字段", code));
        }
    }
    if let Some(metadata) = root.get("ResponseMetadata") {
        let metadata = metadata
            .as_object()
            .ok_or_else(|| log_and_error(kind, "上游 ResponseMetadata 格式无效", None))?;
        if let Some(error) = metadata.get("Error").filter(|error| !error.is_null()) {
            let meta_code = error
                .as_object()
                .and_then(|obj| ["CodeN", "Code", "code"].iter().find_map(|f| obj.get(*f).and_then(integer)));
            let detail = match meta_code {
                Some(c) => format!("上游 ResponseMetadata 错误（业务码 {c}）"),
                None => "上游 ResponseMetadata 返回错误".to_string(),
            };
            return Err(log_and_error(kind, &detail, meta_code));
        }
    }
    Ok(())
}

fn result<'a>(
    root: &'a Value,
    required: bool,
    kind: Kind,
) -> Result<&'a Map<String, Value>, GatewayError> {
    let root = root.as_object().ok_or_else(|| kind.error())?;
    let mut found: Option<&Value> = None;
    for field in ["Result", "result"] {
        if let Some(value) = root.get(field).filter(|value| !value.is_null()) {
            if !value.is_object() || found.is_some_and(|old| old != value) {
                return Err(kind.error());
            }
            found = Some(value);
        }
    }
    match found {
        Some(value) => {
            let fields = value.as_object().ok_or_else(|| kind.error())?;
            for field in ["Code", "code"] {
                if let Some(val) = fields.get(field).filter(|value| !value.is_null()) {
                    let next = integer(val);
                    if next != Some(0) {
                        let detail = match next {
                            Some(c) => format!("上游 Result 业务码 {c}"),
                            None => "上游 Result 业务码格式无效".to_string(),
                        };
                        return Err(log_and_error(kind, &detail, next));
                    }
                }
            }
            for field in ["success", "Success"] {
                if fields
                    .get(field)
                    .filter(|value| !value.is_null())
                    .is_some_and(|value| value != &Value::Bool(true))
                {
                    return Err(log_and_error(kind, "上游 Result 返回失败标记", None));
                }
            }
            for field in ["error", "Error", "__Message.error"] {
                if fields.get(field).is_some_and(|value| {
                    !value.is_null() && value != &Value::Bool(false) && value.as_str() != Some("")
                }) {
                    return Err(log_and_error(kind, "上游 Result 包含错误字段", None));
                }
            }
            Ok(fields)
        }
        None if !required => Ok(root),
        None => Err(log_and_error(kind, "上游响应缺少 Result 对象", None)),
    }
}

fn valid_cn_client_id(client: &str, expected: &str) -> bool {
    client == expected || matches!(client, "ono9krqynydwx5" | "en1oxy7wnw8j9n")
}

pub(super) fn tokens(root: &Value, variant: Variant) -> Result<Tokens, GatewayError> {
    let kind = Kind::Exchange;
    let fields = result(root, true, kind)?;
    let access = text(
        fields,
        &["Token", "token", "AccessToken", "accessToken"],
        16384,
        true,
        kind,
    )?
    .filter(|token| valid_token(token))
    .ok_or_else(|| log_and_error(kind, "响应缺少有效访问令牌", None))?;
    let refresh = text_optional_token(
        fields,
        &["RefreshToken", "refreshToken", "refresh_token"],
        kind,
    )?;
    if refresh.as_ref().is_some_and(|token| !valid_token(token)) {
        return Err(kind.error());
    }
    let expected = variant.client_id();
    for source in [root.as_object().ok_or_else(|| kind.error())?, fields] {
        if text(
            source,
            &["ClientID", "clientId", "client_id"],
            256,
            true,
            kind,
        )?
        .is_some_and(|client| !valid_cn_client_id(&client, expected))
        {
            return Err(kind.error());
        }
    }
    let mut uid_hint = uid(fields, kind)?;
    if let Some(root_uid) = uid(root.as_object().ok_or_else(|| kind.error())?, kind)? {
        if uid_hint.as_ref().is_some_and(|old| old != &root_uid) {
            return Err(kind.error());
        }
        uid_hint = Some(root_uid);
    }
    let mut expires_at = None;
    for field in ["TokenExpireAt", "tokenExpireAt", "ExpiresAt", "expiresAt"] {
        if let Some(value) = fields.get(field).filter(|value| !value.is_null()) {
            let Some(mut next) = integer(value).filter(|value| *value > 0) else {
                continue;
            };
            if next < 100_000_000_000 {
                next = next.checked_mul(1000).ok_or_else(|| kind.error())?;
            }
            if next >= (1_i64 << 53)
                || chrono::DateTime::from_timestamp_millis(next).is_none()
                || expires_at.is_some_and(|old| old != next)
            {
                return Err(kind.error());
            }
            expires_at = Some(next);
        }
    }
    if expires_at.is_none() {
        for field in [
            "TokenExpireDuration",
            "tokenExpireDuration",
            "ExpiresIn",
            "expiresIn",
        ] {
            if let Some(value) = fields.get(field).filter(|value| !value.is_null()) {
                let Some(duration) = integer(value).filter(|value| *value > 0) else {
                    continue;
                };
                let delta_ms = if duration > 1_000_000_000 {
                    duration
                } else {
                    duration.saturating_mul(1000)
                };
                let next = chrono::Utc::now().timestamp_millis().saturating_add(delta_ms);
                if next < (1_i64 << 53) && chrono::DateTime::from_timestamp_millis(next).is_some() {
                    expires_at = Some(next);
                    break;
                }
            }
        }
    }
    // 根层同名材料不能绕过Result提供另一个token/期限；非空冲突一律拒绝。
    for names in [
        &["Token", "token", "AccessToken", "accessToken"][..],
        &["RefreshToken", "refreshToken", "refresh_token"][..],
        &["TokenExpireAt", "tokenExpireAt", "ExpiresAt", "expiresAt"][..],
    ] {
        for name in names {
            if root.get(*name).is_some_and(|value| !value.is_null()) {
                return Err(kind.error());
            }
        }
    }
    Ok(Tokens {
        access: Zeroizing::new(access),
        refresh: refresh.map(Zeroizing::new),
        expires_at,
        uid_hint,
    })
}

pub(super) fn profile(
    root: &Value,
    variant: Variant,
    tokens: &Tokens,
) -> Result<Profile, GatewayError> {
    let kind = Kind::Profile;
    let fields = result(root, false, kind)?;
    let uid = uid(fields, kind)?.ok_or_else(|| log_and_error(kind, "响应缺少有效 UID", None))?;
    let root_fields = root.as_object().ok_or_else(|| kind.error())?;
    if uid_field(root_fields, kind)?.is_some_and(|root_uid| root_uid != uid)
        || tokens.uid_hint.as_ref().is_some_and(|hint| hint != &uid)
    {
        return Err(log_and_error(kind, "响应 UID 与换码阶段不一致", None));
    }
    for source in [root_fields, fields] {
        if text(
            source,
            &["ClientID", "clientId", "client_id"],
            256,
            true,
            kind,
        )?
        .is_some_and(|client| !valid_cn_client_id(&client, variant.client_id()))
        {
            return Err(kind.error());
        }
        if text(
            source,
            &["Token", "token", "AccessToken", "accessToken"],
            16384,
            true,
            kind,
        )?
        .is_some_and(|token| token != tokens.access.as_str())
        {
            return Err(kind.error());
        }
        if text_optional_token(
            source,
            &["RefreshToken", "refreshToken", "refresh_token"],
            kind,
        )?
        .is_some_and(|token| tokens.refresh.as_deref().map(String::as_str) != Some(token.as_str()))
        {
            return Err(kind.error());
        }
    }
    let nickname = display_text(
        fields,
        &[
            "ScreenName",
            "screenName",
            "Nickname",
            "nickname",
            "Name",
            "name",
            "displayName",
        ],
        480,
        kind,
    )?;
    let enterprise = display_text(
        fields,
        &["EnterpriseID", "enterpriseId", "TenantID", "tenantId"],
        480,
        kind,
    )?;
    Ok(Profile {
        uid,
        nickname,
        enterprise,
    })
}

const UID_FIELDS: &[&str] = &["UserID", "userId", "uid", "UID", "user_id"];
fn uid(fields: &Map<String, Value>, kind: Kind) -> Result<Option<String>, GatewayError> {
    uid_field(fields, kind)
}
fn uid_field(fields: &Map<String, Value>, kind: Kind) -> Result<Option<String>, GatewayError> {
    let mut found = None;
    for field in UID_FIELDS {
        if let Some(value) = fields.get(*field) {
            if value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()) {
                continue;
            }
            let next = match value {
                Value::String(text) => text.trim().to_string(),
                Value::Number(number) => {
                    let Some(value) = number.as_u64() else {
                        return Err(kind.error());
                    };
                    if value == 0 {
                        continue;
                    }
                    value.to_string()
                }
                _ => return Err(kind.error()),
            };
            if next.len() > 480
                || next.chars().any(|ch| ch.is_control() || ch.is_whitespace())
                || matches!(
                    next.to_ascii_lowercase().as_str(),
                    "unknown" | "unknown-cn" | "solo-unknown" | "unknown-intl" | "0"
                )
                || found.as_ref().is_some_and(|old| old != &next)
            {
                return Err(kind.error());
            }
            found = Some(next);
        }
    }
    Ok(found)
}

fn text(
    fields: &Map<String, Value>,
    names: &[&str],
    limit: usize,
    header: bool,
    kind: Kind,
) -> Result<Option<String>, GatewayError> {
    let mut found = None;
    for name in names {
        if let Some(value) = fields.get(*name) {
            if value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()) {
                continue;
            }
            let next = value
                .as_str()
                .filter(|text| {
                    !text.is_empty()
                        && text.len() <= limit
                        && text.trim() == *text
                        && !text.chars().any(char::is_control)
                        && (!header
                            || text.is_ascii()
                                && !text.bytes().any(|byte| byte.is_ascii_whitespace()))
                })
                .ok_or_else(|| kind.error())?;
            if found.as_ref().is_some_and(|old: &String| old != next) {
                return Err(kind.error());
            }
            found = Some(next.to_string());
        }
    }
    Ok(found)
}

fn text_optional_token(
    fields: &Map<String, Value>,
    names: &[&str],
    kind: Kind,
) -> Result<Option<String>, GatewayError> {
    let mut found = None;
    for name in names {
        if let Some(value) = fields.get(*name) {
            if value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()) {
                continue;
            }
            let token = value
                .as_str()
                .filter(|text| valid_token(text))
                .ok_or_else(|| kind.error())?;
            if found.as_ref().is_some_and(|old: &String| old != token) {
                return Err(kind.error());
            }
            found = Some(token.to_string());
        }
    }
    Ok(found)
}

// 昵称/租户只是可选显示读数，空或null保留未知；不影响UID的严格必需门。
fn display_text(
    fields: &Map<String, Value>,
    names: &[&str],
    limit: usize,
    _kind: Kind,
) -> Result<Option<String>, GatewayError> {
    for name in names {
        if let Some(value) = fields.get(*name) {
            let next = match value {
                Value::String(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty()
                        || trimmed == "0"
                        || trimmed.len() > limit
                        || trimmed.chars().any(char::is_control)
                    {
                        continue;
                    }
                    trimmed.to_string()
                }
                Value::Number(number) => {
                    let Some(value) = number.as_u64().filter(|value| *value > 0) else {
                        continue;
                    };
                    value.to_string()
                }
                _ => continue,
            };
            return Ok(Some(next));
        }
    }
    Ok(None)
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_u64().and_then(|n| i64::try_from(n).ok()))
            .or_else(|| number.as_f64().map(|n| n as i64)),
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.parse().ok()).flatten()
        }
        _ => None,
    }
}

struct Shape {
    depth: usize,
}
impl<'de> DeserializeSeed<'de> for Shape {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, decoder: D) -> Result<(), D::Error> {
        decoder.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Shape {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bounded Trae JSON with unique keys")
    }
    fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_string<E: de::Error>(self, mut text: String) -> Result<(), E> {
        text.zeroize();
        Ok(())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<(), A::Error> {
        if self.depth >= 16 {
            return Err(de::Error::custom("Trae JSON depth exceeded"));
        }
        while sequence
            .next_element_seed(Shape {
                depth: self.depth + 1,
            })?
            .is_some()
        {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<(), A::Error> {
        if self.depth >= 16 {
            return Err(de::Error::custom("Trae JSON depth exceeded"));
        }
        let mut seen = BTreeSet::new();
        while let Some(key) = fields.next_key::<String>()? {
            if key.len() > 256 || seen.len() >= 1024 || !seen.insert(key) {
                return Err(de::Error::custom(
                    "Trae JSON field repeated or exceeded limit",
                ));
            }
            fields.next_value_seed(Shape {
                depth: self.depth + 1,
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_biz_code_and_decode_preserve_numeric_code_without_leaking_body() {
        let body = br#"{"Code":4001,"Message":"secret_token_abc_should_not_leak"}"#;
        assert_eq!(sanitized_biz_code(body), Some(4001));
        let err = decode(body, Kind::Exchange).err().expect("non-zero biz code must fail");
        assert_eq!(err.status_code, 502);
        assert_eq!(err.code.as_deref(), Some("trae_oauth_code_exchange_stopped"));
        assert_eq!(err.upstream_code, Some(4001));
        assert!(err.message.contains("4001"));
        assert!(!err.message.contains("secret_token_abc"));

        let meta_body = br#"{"ResponseMetadata":{"Error":{"CodeN":100025,"Message":"private_detail"}}}"#;
        assert_eq!(sanitized_biz_code(meta_body), Some(100025));
        let meta_err = decode(meta_body, Kind::Profile).err().expect("ResponseMetadata.Error must fail");
        assert_eq!(meta_err.code.as_deref(), Some("trae_oauth_identity_unconfirmed"));
        assert_eq!(meta_err.upstream_code, Some(100025));
        assert!(!meta_err.message.contains("private_detail"));
    }
}
