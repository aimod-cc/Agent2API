use axum::body::Bytes;
use axum::response::Response;

use crate::server::{config, errors};
use crate::server::http::{ok_json, parse_body};

pub fn get_provider_groups() -> Response {
    ok_json(serde_json::json!(*config::provider_groups_settings()))
}

pub fn save_provider_groups(body: &Bytes) -> Response {
    let payload = match parse_body(body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let settings = match serde_json::from_value::<config::ProviderGroupsSettings>(payload) {
        Ok(settings) => settings,
        Err(error) => return errors::management_error(400, format!("提供商分组参数格式错误: {error}")),
    };
    let validated = match config::normalize_provider_groups(settings) {
        Ok(settings) => settings,
        Err(error) => return errors::management_error(400, error),
    };
    match config::save_provider_groups(validated) {
        Ok(saved) => ok_json(serde_json::json!(saved)),
        Err(error) => errors::management_error(500, error),
    }
}
