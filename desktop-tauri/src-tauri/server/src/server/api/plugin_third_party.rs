//! 第三方沙箱插件源与预览确认安装接口。

use axum::body::Bytes;
use axum::response::Response;
use serde_json::json;

use crate::server::core::plugin_host::third_party;
use crate::server::errors::management_error;
use crate::server::http::{ok_json, parse_body};

pub async fn list_sources() -> Response {
    let states = crate::server::core::task_state::read_all().unwrap_or_default();
    ok_json(json!({
        "sources": third_party::catalog::custom_sources_snapshot_with_states(&states),
        "communityWasm": third_party::catalog::community_snapshot_with_states(&states),
    }))
}

pub async fn add_source(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let name = payload["name"].as_str().unwrap_or("");
    let url = payload["url"].as_str().unwrap_or("");
    let source = match third_party::sources::add(name, url) {
        Ok(source) => source,
        Err(error) => return management_error(400, error),
    };
    let refresh_error = third_party::catalog::refresh_custom_source(&source, true)
        .await
        .err();
    let snapshot = third_party::catalog::custom_source_snapshot(&source.id)
        .unwrap_or_else(|| json!(source));
    ok_json(json!({ "source": snapshot, "refreshError": refresh_error }))
}

pub async fn update_source(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    if id.is_empty() {
        return management_error(400, "缺少插件源标识");
    }
    let name = payload.get("name").and_then(|v| v.as_str());
    let url = payload.get("url").and_then(|v| v.as_str());
    let enabled = payload.get("enabled").and_then(|v| v.as_bool());
    let source = match third_party::sources::update(id, name, url, enabled) {
        Ok(source) => source,
        Err(error) => return management_error(400, error),
    };
    let refresh_error = if source.enabled && (url.is_some() || enabled == Some(true)) {
        third_party::catalog::refresh_custom_source(&source, true)
            .await
            .err()
    } else {
        None
    };
    let snapshot = third_party::catalog::custom_source_snapshot(&source.id)
        .unwrap_or_else(|| json!(source));
    ok_json(json!({ "source": snapshot, "refreshError": refresh_error }))
}

pub async fn delete_source(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    if id.is_empty() {
        return management_error(400, "缺少插件源标识");
    }
    match third_party::sources::remove(id) {
        Ok(()) => ok_json(json!({ "removed": true, "id": id })),
        Err(error) => management_error(400, error),
    }
}

pub async fn refresh_sources(body: Bytes) -> Response {
    let payload = if body.is_empty() {
        json!({})
    } else {
        match parse_body(&body) {
            Ok(payload) => payload,
            Err(error) => return management_error(400, error.message),
        }
    };
    if let Some(source_id) = payload["sourceId"].as_str().filter(|value| !value.is_empty()) {
        let Some(source) = third_party::sources::find(source_id) else {
            return management_error(404, "找不到指定的自定义插件源");
        };
        let error = third_party::catalog::refresh_custom_source(&source, true)
            .await
            .err();
        let snapshot = third_party::catalog::custom_source_snapshot(&source.id);
        return ok_json(json!({ "source": snapshot, "error": error }));
    }
    if payload["communityOnly"].as_bool() == Some(true) {
        let error = third_party::catalog::refresh_community_wasm(true).await.err();
        return ok_json(json!({
            "communityWasm": third_party::catalog::community_snapshot(),
            "error": error,
        }));
    }
    third_party::catalog::refresh_all(true).await;
    let states = crate::server::core::task_state::read_all().unwrap_or_default();
    ok_json(json!({
        "sources": third_party::catalog::custom_sources_snapshot_with_states(&states),
        "communityWasm": third_party::catalog::community_snapshot_with_states(&states),
    }))
}

pub async fn prepare_install(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    match third_party::install::prepare(&payload).await {
        Ok(preview) => ok_json(preview),
        Err(error) => management_error(400, error),
    }
}

pub async fn confirm_install(
    axum::extract::State(state): axum::extract::State<crate::server::ServerState>,
    body: Bytes,
) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let token = payload["token"].as_str().unwrap_or("");
    let sha256 = payload["sha256"].as_str().unwrap_or("");
    match third_party::install::confirm(token, sha256).await {
        Ok(result) => {
            if result["kind"] == "local_collector"
                && result["collectorPack"]["enabled"] == true
                && crate::server::core::local_direct::settings::load().enabled
            {
                if let Some(cid) = result["collectorPack"]["collectorId"].as_str() {
                    crate::server::core::local_direct::trigger_background_sync(
                        state.request_stats(),
                        Some(state.store().clone()),
                        false,
                        Some(cid.to_string()),
                    );
                }
            }
            ok_json(result)
        }
        Err(error) => management_error(400, error),
    }
}
