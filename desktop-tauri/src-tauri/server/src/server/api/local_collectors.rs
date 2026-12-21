//! 本机采集插件管理接口（列表、商店安装、启停、卸载、包内图标托管）。

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::server::core::local_direct::{self, manifest, registry, settings, store_remote};
use crate::server::errors::management_error;
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

pub async fn list(State(state): State<ServerState>) -> Response {
    let stats = state.request_stats();
    match crate::server::core::blocking::run(move || {
        let cfg = settings::load();
        let installed = manifest::list_installed();
        let agent_errors = local_direct::agent_errors_snapshot();
        let packs = registry::installed_packs_json(&cfg, &stats, &agent_errors);
        let (store, updates) = store_remote::store_snapshot(&installed);
        Ok::<Value, String>(json!({
            "enabled": cfg.enabled,
            "packs": packs,
            "store": store,
            "updates": updates,
            "updatableCount": updates.len(),
        }))
    })
    .await
    {
        Ok(Ok(val)) => ok_json(val),
        Ok(Err(err)) => management_error(400, err),
        Err(err) => management_error(500, err.to_string()),
    }
}

pub async fn install_store(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(v) => v,
        Err(err) => return management_error(400, err.message),
    };
    let pack_id = payload["id"].as_str().unwrap_or("").trim().to_string();
    if pack_id.is_empty() {
        return management_error(400, "缺少插件标识 id");
    }
    match store_remote::install_from_store(&pack_id).await {
        Ok(pack) => {
            if settings::load().enabled && pack.enabled {
                local_direct::trigger_background_sync(
                    state.request_stats(),
                    Some(state.store().clone()),
                    false,
                    Some(pack.collector_id.clone()),
                );
            }
            ok_json(json!({ "success": true, "pack": pack }))
        }
        Err(err) => management_error(400, err),
    }
}

pub async fn set_enabled(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(v) => v,
        Err(err) => return management_error(400, err.message),
    };
    let pack_id = payload["id"].as_str().unwrap_or("").trim().to_string();
    let Some(enabled) = payload["enabled"].as_bool() else {
        return management_error(400, "缺少 enabled 布尔值");
    };
    if pack_id.is_empty() {
        return management_error(400, "缺少插件标识 id");
    }
    match crate::server::core::blocking::run(move || manifest::set_pack_enabled(&pack_id, enabled))
        .await
    {
        Ok(Ok(pack)) => {
            if enabled && settings::load().enabled {
                local_direct::trigger_background_sync(
                    state.request_stats(),
                    Some(state.store().clone()),
                    false,
                    Some(pack.collector_id.clone()),
                );
            }
            ok_json(json!({ "success": true, "pack": pack }))
        }
        Ok(Err(err)) => management_error(400, err),
        Err(err) => management_error(500, err.to_string()),
    }
}

pub async fn export_pack(Path(id): Path<String>) -> Response {
    let pack_id = id.trim().to_string();
    if pack_id.is_empty() {
        return management_error(400, "缺少插件标识 id");
    }
    match crate::server::core::blocking::run(move || manifest::export_pack_zip(&pack_id)).await {
        Ok(Ok((filename, bytes))) => ok_json(
            crate::server::core::plugin_host::export::export_zip_json(filename, bytes),
        ),
        Ok(Err(err)) => management_error(400, err),
        Err(err) => management_error(500, format!("采集插件导出任务中断：{err}")),
    }
}

pub async fn uninstall(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(v) => v,
        Err(err) => return management_error(400, err.message),
    };
    let pack_id = payload["id"].as_str().unwrap_or("").trim().to_string();
    if pack_id.is_empty() {
        return management_error(400, "缺少插件标识 id");
    }
    match crate::server::core::blocking::run(move || manifest::uninstall_pack(&pack_id)).await {
        Ok(Ok(pack)) => ok_json(json!({ "success": true, "removed": pack })),
        Ok(Err(err)) => management_error(400, err),
        Err(err) => management_error(500, err.to_string()),
    }
}

/// 公开托管已安装本机采集插件的包内静态图标（路径严格按包 id 查表，不接受任意磁盘路径）。
pub async fn serve_icon(Path(pack_id): Path<String>) -> Response {
    let clean = pack_id.trim().to_string();
    if !manifest::is_valid_slug(&clean) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let found = crate::server::core::blocking::run(move || {
        let Some((path, mime)) = manifest::resolve_icon_file(&clean) else {
            return None;
        };
        let bytes = std::fs::read(&path).ok()?;
        Some((bytes, mime))
    })
    .await
    .ok()
    .flatten();

    let Some((bytes, mime)) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=3600"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}
