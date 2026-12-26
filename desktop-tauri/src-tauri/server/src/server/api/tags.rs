//! 标签（tags）管理 API：`GET/PUT /api/tags`。
//!
//! 与 `/api/accounts/provider-groups` 同形（见 `api::accounts_provider_groups`）：
//! GET 读当前整份设置，PUT 整份替换并返回归一化后的结果。标签定义与绑定
//! 存在 `kv` 表的 `tags` 行（见 `config::tags` 模块头），本模块只做
//! 「HTTP 形状 ↔ core 调用」的翻译。
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use crate::server::{config, errors};
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

/// GET /api/tags
pub async fn get_tags(State(_state): State<ServerState>) -> Response {
    ok_json(serde_json::json!(*config::tags_settings()))
}

/// PUT /api/tags —— body 是整份 `{definitions, accounts, providers, models}`
pub async fn save_tags(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let settings = match serde_json::from_value::<config::TagsSettings>(payload) {
        Ok(settings) => settings,
        Err(error) => return errors::management_error(400, format!("标签参数格式错误: {error}")),
    };
    let validated = match config::normalize_tags(settings) {
        Ok(settings) => settings,
        Err(error) => return errors::management_error(400, error),
    };
    match config::save_tags(validated) {
        Ok(saved) => ok_json(serde_json::json!(saved)),
        Err(error) => errors::management_error(500, error),
    }
}