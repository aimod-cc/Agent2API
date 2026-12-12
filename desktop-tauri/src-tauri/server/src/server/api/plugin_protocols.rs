//! 插件提供商的请求协议覆盖：面板「模型」页读写。
//!
//! 存的是**宿主级**覆盖（见 `core/plugin_host/protocol_overrides`），
//! 与插件自己的声明分开：插件升级、重装都不会冲掉用户的纠正。

use axum::{body::Bytes, extract::Path, response::Response};

use crate::server::core::plugin_host::protocol_overrides;
use crate::server::errors::management_error;
use crate::server::http::{ok_json, parse_body};

/// `GET /api/plugins/protocols`：读整份覆盖表。
pub async fn list() -> Response {
    ok_json(protocol_overrides::snapshot())
}

/// `PUT /api/plugins/protocols/{provider}`：写入一家提供商的覆盖。
///
/// 请求体：`{ "protocol": "responses" | null, "models": { "<模型 id>": "anthropic" } }`；
/// 两个字段都空等于删掉这家。
pub async fn save(Path(provider): Path<String>, body: Bytes) -> Response {
    if body.len() > 64 * 1024 {
        return management_error(413, "协议覆盖输入过大");
    }
    let value = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, error.message),
    };
    if !value.is_object() {
        return management_error(400, "协议覆盖请求必须是对象");
    }
    match protocol_overrides::set(&provider, value.get("protocol"), value.get("models")) {
        Ok(snapshot) => ok_json(snapshot),
        Err(message) => management_error(400, message),
    }
}

/// `DELETE /api/plugins/protocols/{provider}`：清掉这家提供商的全部覆盖。
pub async fn clear(Path(provider): Path<String>) -> Response {
    match protocol_overrides::clear(&provider) {
        Ok(snapshot) => ok_json(snapshot),
        Err(message) => management_error(400, message),
    }
}
