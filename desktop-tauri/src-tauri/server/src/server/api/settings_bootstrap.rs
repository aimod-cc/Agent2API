//! `GET /api/settings/bootstrap` —— 设置页一次取齐所有只读配置，避免进入设置页时并发 25+ 条小请求阻塞低带宽通道。

use axum::extract::{Query, State};
use axum::response::Response;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::{
    backup_api, captcha, client_identification, cloud_sync, config_api, cors, debug_api,
    image_compress, model_meta, model_pricing, notifications, panel, panel_oauth, privacy,
    prompt_rules, queue_api, quota, reasoning_collapse, role_compat, sanitize, stats_api, storage_api,
    stream_keepalive, timeouts_api, usage_schedule, web_tools,
};
use crate::server::http::ok_json;
use crate::server::ServerState;

async fn read_json(resp: Response) -> Value {
    if !resp.status().is_success() {
        return Value::Null;
    }
    let Ok(bytes) = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024).await else {
        return Value::Null;
    };
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let Some(inner) = value
        .as_object()
        .filter(|obj| obj.get("success") == Some(&Value::Bool(true)))
        .and_then(|obj| obj.get("data"))
    {
        return inner.clone();
    }
    value
}

async fn batch_core(state: &ServerState) -> (Value, Value, Value, Value, Value, Value, Value, Value, Value) {
    tokio::join!(
        async { read_json(stats_api::get_retention(State(state.clone())).await).await },
        async { read_json(timeouts_api::get_timeouts(State(state.clone())).await).await },
        async { read_json(stream_keepalive::get_stream_keepalive(State(state.clone())).await).await },
        async { read_json(queue_api::get_queue(State(state.clone())).await).await },
        async { read_json(image_compress::get_image_compress(State(state.clone())).await).await },
        debug_api::bootstrap_snapshot(),
        async { read_json(sanitize::get_sanitize(State(state.clone())).await).await },
        async { read_json(privacy::get_privacy(State(state.clone())).await).await },
        async { read_json(role_compat::get_role_compat(State(state.clone())).await).await },
    )
}

async fn batch_features(state: &ServerState) -> (Value, Value, Value, Value, Value, Value, Value, Value, Value) {
    tokio::join!(
        async { read_json(reasoning_collapse::get_reasoning_collapse(State(state.clone())).await).await },
        async { read_json(cors::get_cors(State(state.clone())).await).await },
        async { read_json(quota::get_settings(State(state.clone())).await).await },
        async { read_json(storage_api::get_storage(State(state.clone())).await).await },
        async { read_json(panel::panel_account().await).await },
        async { read_json(model_meta::get_metadata(State(state.clone())).await).await },
        async { read_json(model_pricing::get_model_pricing().await).await },
        async { read_json(backup_api::restore_progress().await).await },
        async { read_json(config_api::get_config(State(state.clone())).await).await },
    )
}

async fn batch_panels(state: &ServerState) -> (Value, Value, Value, Value, Value, Value, Value, Value) {
    tokio::join!(
        async { read_json(web_tools::get_settings(State(state.clone())).await).await },
        async { read_json(captcha::get_captcha(State(state.clone())).await).await },
        async { read_json(panel_oauth::get_oauth_settings().await).await },
        async { read_json(notifications::get_notifications().await).await },
        async { read_json(cloud_sync::get_settings(State(state.clone())).await).await },
        async { read_json(client_identification::get_settings().await).await },
        async { read_json(usage_schedule::get_usage_schedule(State(state.clone())).await).await },
        async { read_json(prompt_rules::get_settings(State(state.clone())).await).await },
    )
}

/// GET /api/settings/bootstrap —— 分批并行汇总设置页首屏所需配置快照。
pub async fn get_bootstrap(
    State(state): State<ServerState>,
    Query(_query): Query<HashMap<String, String>>,
) -> Response {
    let (
        (retention, timeouts, stream_keepalive, queue, image_compress, debug, sanitize, privacy, developer_role_compat),
        (reasoning_collapse, cors, quota_api, storage, panel_account, models_metadata, model_pricing, backup_progress, config),
        (web_tool_emulation, captcha, oauth_settings, notifications, cloud_sync, client_identification, usage_schedule, prompt_rules),
    ) = tokio::join!(
        batch_core(&state),
        batch_features(&state),
        batch_panels(&state),
    );

    ok_json(json!({
        "retention": retention,
        "timeouts": timeouts,
        "streamKeepalive": stream_keepalive,
        "queue": queue,
        "imageCompress": image_compress,
        "debug": debug,
        "sanitize": sanitize,
        "privacy": privacy,
        "developerRoleCompat": developer_role_compat,
        "reasoningCollapse": reasoning_collapse,
        "cors": cors,
        "quotaApi": quota_api,
        "storage": storage,
        "panelAccount": panel_account,
        "modelsMetadata": models_metadata,
        "modelPricing": model_pricing,
        "backupProgress": backup_progress,
        "config": config,
        "webToolEmulation": web_tool_emulation,
        "captcha": captcha,
        "oauthSettings": oauth_settings,
        "notifications": notifications,
        "cloudSync": cloud_sync,
        "clientIdentification": client_identification,
        "usageSchedule": usage_schedule,
        "promptRules": prompt_rules,
    }))
}
