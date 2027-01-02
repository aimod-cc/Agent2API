//! 插件管理接口。在线安装启动后台任务；状态读取不触发外网请求。

use axum::body::Bytes;
use axum::response::Response;
use base64::Engine;
use serde_json::{json, Value};

use crate::server::core::plugin_host;
use crate::server::core::external_plugins;
use crate::server::core::plugin_host::update::MAX_PACK_BYTES;
use crate::server::errors::management_error;
use crate::server::http::{ok_json, parse_body};

// 外部进程插件包上限 96 MiB（WASM 包仍在解码后按 24 MiB 校验）。
const MAX_EXTERNAL_PACK_BYTES: usize = external_plugins::MAX_EXTERNAL_PACK_BYTES;
const MAX_EXTERNAL_BASE64_BYTES: usize = (MAX_EXTERNAL_PACK_BYTES + 2) / 3 * 4;
// 仅插件上传路由使用：96 MiB ZIP 的 base64 为 128 MiB，另留有限的 JSON 开销。
pub(crate) const MAX_PACK_UPLOAD_BYTES: usize = MAX_EXTERNAL_BASE64_BYTES + 1024 * 1024;
const MAX_SCRIPT_ARCHIVE_BYTES: usize = plugin_host::script::MAX_PACKAGE_BYTES;
const MAX_SCRIPT_ARCHIVE_BASE64_BYTES: usize = (MAX_SCRIPT_ARCHIVE_BYTES + 2) / 3 * 4;
pub(crate) const MAX_SCRIPT_ARCHIVE_UPLOAD_BYTES: usize =
    MAX_SCRIPT_ARCHIVE_BASE64_BYTES + 1024 * 1024;

pub async fn startup() -> Response {
    ok_json(plugin_host::startup::snapshot())
}

pub use super::plugins_list::ListQuery;

pub async fn list(
    axum::extract::State(state): axum::extract::State<crate::server::ServerState>,
    axum::extract::Query(query): axum::extract::Query<ListQuery>,
) -> Response {
    let store = state.store().clone();
    let built = tokio::task::spawn_blocking(move || super::plugins_list::build_list_response(store, query))
        .await;
    match built {
        Ok(result) => ok_json(result),
        Err(error) => management_error(500, format!("插件状态读取中断：{error}")),
    }
}

pub async fn install_script(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let name = payload.get("source").filter(|value| value.is_string())
        .unwrap_or(&payload["name"]).as_str().unwrap_or("").trim().to_string();
    let version = payload["version"].as_str().unwrap_or("").trim().to_string();
    let trusted = payload["trusted"].as_bool().unwrap_or(false);
    let expected_id = payload["id"].as_str().map(str::to_string);
    match plugin_host::script::install(name, version, trusted, expected_id) {
        Ok(operation) => ok_json(json!({ "operation": operation })),
        Err(error) => management_error(400, error),
    }
}

fn script_archive_size_error() -> String {
    format!(
        "脚本插件包必须为非空且不超过 {} MiB 的 .tgz / .tar.gz / .tar 压缩包",
        MAX_SCRIPT_ARCHIVE_BYTES / (1024 * 1024)
    )
}

fn decode_script_archive_bytes(payload: &Value) -> Result<Vec<u8>, String> {
    let encoded = payload
        .get("archiveB64")
        .or_else(|| payload.get("packB64"))
        .or_else(|| payload.get("fileB64"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "缺少 archiveB64".to_string())?;
    let encoded = encoded
        .split_once("base64,")
        .map(|(_, text)| text)
        .unwrap_or(encoded)
        .trim();
    if encoded.len() > MAX_SCRIPT_ARCHIVE_BASE64_BYTES {
        return Err(script_archive_size_error());
    }
    let padding = encoded
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'=')
        .take(2)
        .count();
    let estimated =
        (encoded.len() / 4 * 3 + encoded.len() % 4 * 3 / 4).saturating_sub(padding);
    if estimated == 0 || estimated > MAX_SCRIPT_ARCHIVE_BYTES {
        return Err(script_archive_size_error());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| format!("脚本插件包内容不是合法 base64：{error}"))?;
    if bytes.is_empty() || bytes.len() > MAX_SCRIPT_ARCHIVE_BYTES {
        return Err(script_archive_size_error());
    }
    Ok(bytes)
}

pub async fn install_script_archive(
    axum::extract::Query(query): axum::extract::Query<InstallQuery>,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return management_error(400, "请求体是空的：请选择 .tgz / .tar.gz / .tar 脚本插件包后重试");
    }
    if body.len() > MAX_SCRIPT_ARCHIVE_UPLOAD_BYTES {
        return management_error(400, script_archive_size_error());
    }
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let bytes = match decode_script_archive_bytes(&payload) {
        Ok(bytes) => bytes,
        Err(error) => return management_error(400, error),
    };
    if query.preview {
        return match tokio::task::spawn_blocking(move || plugin_host::script::preview_archive(&bytes))
            .await
        {
            Ok(Ok(preview)) => ok_json(json!({ "preview": preview })),
            Ok(Err(error)) => management_error(400, error),
            Err(error) => management_error(500, format!("脚本插件校验任务中断：{error}")),
        };
    }
    let trusted = payload["trusted"].as_bool().unwrap_or(false);
    let file_name = payload["fileName"]
        .as_str()
        .unwrap_or("plugin.tgz")
        .to_string();
    let expected_id = payload["expectedId"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(query.expected_id);
    let expected_name = payload["expectedName"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let expected_version = payload["expectedVersion"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(query.expected_version);
    let expected_sha256 = payload["expectedSha256"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(query.expected_sha256);
    match plugin_host::script::install_archive(
        bytes,
        file_name,
        trusted,
        expected_id,
        expected_name,
        expected_version,
        expected_sha256,
    ) {
        Ok(operation) => ok_json(json!({ "operation": operation })),
        Err(error) => management_error(400, error),
    }
}

pub async fn script_prompts(
    axum::extract::State(state): axum::extract::State<crate::server::ServerState>,
    body: Bytes,
) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let provider = payload["provider"].as_str().unwrap_or("");
    if !plugin_host::script::known_provider(provider) {
        return management_error(400, "未知的脚本提供商");
    }
    let Some(adapter) = crate::server::core::providers::adapter::adapter_by_id(provider) else {
        return management_error(503, "脚本提供商尚未就绪");
    };
    match adapter.admin_action(state.store(), "", "auth.prompts", &payload).await {
        Ok(value) => ok_json(value),
        Err(error) => management_error(error.status_code, error.message),
    }
}

pub async fn script_settings(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    match plugin_host::script::configure(payload).await {
        Ok(value) => ok_json(value),
        Err(error) => management_error(400, error),
    }
}

pub async fn script_runtime() -> Response {
    ok_json(plugin_host::script::runtime_snapshot())
}

pub async fn test_script_runtime(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    match plugin_host::script::test_runtime(payload).await {
        Ok(value) => ok_json(value),
        Err(error) => management_error(400, error),
    }
}

pub async fn save_script_runtime(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    match plugin_host::script::configure_runtime(payload).await {
        Ok(value) => ok_json(value),
        Err(error) => management_error(400, error),
    }
}

pub async fn change_script(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").to_string();
    let action = payload["action"].as_str().unwrap_or("").to_string();
    if action == "dismiss_error" {
        let operation_id = payload["operationId"].as_str().filter(|value| !value.is_empty());
        return match plugin_host::script::dismiss_error(operation_id) {
            Ok(operation) => ok_json(json!({ "operation": operation })),
            Err(error) => management_error(400, error),
        };
    }
    if action == "bind_alias" {
        let original = payload["original"].as_str().unwrap_or("").to_string();
        let alias = payload["alias"].as_str().unwrap_or("").to_string();
        return match plugin_host::script::bind_alias(id, original, alias) {
            Ok(operation) => ok_json(json!({ "operation": operation })),
            Err(error) => management_error(400, error),
        };
    }
    let enabled = payload["enabled"].as_bool();
    let provider = payload["provider"].as_str().map(str::to_string);
    match plugin_host::script::change(id, action, enabled, provider) {
        Ok(operation) => ok_json(json!({ "operation": operation })),
        Err(error) => management_error(400, error),
    }
}

/// 脚本插件的「检查更新」：立刻去问一遍上游（分发索引 / npm / GitHub），
/// 返回刷新后的结果。与本体插件的 `GET /api/plugins/update` 同一分工 ——
/// 界面点一次，后台算一轮，页面自己轮询。
pub async fn refresh_script_catalog() -> Response {
    crate::server::core::maintenance::tasks::launch_magpie_for_refresh();
    ok_json(plugin_host::script::catalog_status())
}

pub async fn check_script_updates() -> Response {
    ok_json(crate::server::core::maintenance::tasks::check_magpie_for_plugins_page().await)
}

pub async fn settings() -> Response {
    ok_json(json!(plugin_host::settings::current()))
}

pub async fn save_settings(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    match plugin_host::settings::configure(&payload) {
        Ok(result) => ok_json(result),
        Err(error) => management_error(400, error),
    }
}

pub async fn progress() -> Response {
    let mut result = plugin_host::operations::snapshot();
    result["maxPackBytes"] = json!(MAX_EXTERNAL_PACK_BYTES);
    ok_json(result)
}

#[derive(serde::Deserialize, Default)]
pub struct InstallQuery {
    #[serde(default)]
    background: bool,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    expected_id: Option<String>,
    #[serde(default)]
    expected_version: Option<String>,
    #[serde(default)]
    expected_sha256: Option<String>,
}

pub async fn install(
    axum::extract::State(state): axum::extract::State<crate::server::ServerState>,
    axum::extract::Query(query): axum::extract::Query<InstallQuery>,
    body: Bytes,
) -> Response {
    let bytes = match pack_bytes(&body) {
        Ok(bytes) => bytes,
        Err(error) => return management_error(400, error),
    };
    if bytes.is_empty() || bytes.len() > MAX_EXTERNAL_PACK_BYTES {
        return management_error(400, upload_size_error());
    }
    let expected_id = query.expected_id.clone();
    let expected_version = query.expected_version.clone();
    if external_plugins::looks_like_external_zip(&bytes) {
        let external_bytes = bytes.clone();
        let external_id = expected_id.clone();
        let external_version = expected_version.clone();
        let prepared = match tokio::task::spawn_blocking(move || {
            external_plugins::prepare_zip(&external_bytes, external_id.as_deref(), external_version.as_deref())
        })
        .await
        {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(error)) => return management_error(400, error),
            Err(error) => return management_error(500, format!("外部插件校验任务中断：{error}")),
        };
        let preview = external_plugins::preview(&prepared);
        if query
            .expected_sha256
            .as_deref()
            .is_some_and(|expected| preview["sha256"].as_str() != Some(expected))
        {
            return management_error(400, "插件包与预览时的内容不同，请重新选择文件");
        }
        if query.preview {
            return ok_json(json!({ "preview": preview }));
        }
        let pack = match tokio::task::spawn_blocking(move || external_plugins::install_zip(prepared)).await {
            Ok(Ok(pack)) => pack,
            Ok(Err(error)) => return management_error(400, format!("安装失败：{error}")),
            Err(error) => return management_error(500, format!("外部插件安装任务中断：{error}")),
        };
        let mut result = plugin_host::management_snapshot_with_packs(&plugin_host::list_packs());
        result["pack"] = json!(pack);
        result["installNotice"] = json!("外部进程插件已安装并启动");
        return ok_json(result);
    }
    if bytes.len() > MAX_PACK_BYTES {
        return management_error(400, pack_size_error());
    }
    if crate::server::core::local_direct::manifest::looks_like_collector_zip(&bytes) {
        let prepared = match tokio::task::spawn_blocking(move || {
            crate::server::core::local_direct::manifest::prepare_zip_bytes(
                &bytes,
                expected_id.as_deref(),
                expected_version.as_deref(),
                false,
            )
        })
        .await
        {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(error)) => return management_error(400, error),
            Err(error) => return management_error(500, format!("采集插件校验任务中断：{error}")),
        };
        let preview = prepared.preview();
        if query
            .expected_sha256
            .as_deref()
            .is_some_and(|expected| preview["sha256"].as_str() != Some(expected))
        {
            return management_error(400, "插件包与预览时的内容不同，请重新选择文件");
        }
        if query.preview {
            return ok_json(json!({ "preview": preview }));
        }
        return match tokio::task::spawn_blocking(move || prepared.install()).await {
            Ok(Ok(saved)) => {
                if crate::server::core::local_direct::settings::load().enabled && saved.enabled {
                    crate::server::core::local_direct::trigger_background_sync(
                        state.request_stats(),
                        Some(state.store().clone()),
                        false,
                        Some(saved.collector_id.clone()),
                    );
                }
                ok_json(json!({ "kind": "local_collector", "collectorPack": saved }))
            }
            Ok(Err(error)) => management_error(400, format!("安装失败：{error}")),
            Err(error) => management_error(500, format!("采集插件安装任务中断：{error}")),
        };
    }
    if crate::server::core::task_plugins::store_remote::looks_like_task_plugin_zip(&bytes) {
        let prepared = match tokio::task::spawn_blocking(move || {
            crate::server::core::task_plugins::store_remote::prepare_zip_bytes(
                &bytes,
                expected_id.as_deref(),
                expected_version.as_deref(),
            )
        })
        .await
        {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(error)) => return management_error(400, error),
            Err(error) => return management_error(500, format!("插件校验任务中断：{error}")),
        };
        let preview = prepared.preview();
        if query
            .expected_sha256
            .as_deref()
            .is_some_and(|expected| preview["sha256"].as_str() != Some(expected))
        {
            return management_error(400, "插件包与预览时的内容不同，请重新选择文件");
        }
        if query.preview {
            return ok_json(json!({ "preview": preview }));
        }
        return match tokio::task::spawn_blocking(move || prepared.install()).await {
            Ok(Ok(saved)) => ok_json(json!({ "kind": "task_script", "taskPlugin": saved })),
            Ok(Err(error)) => management_error(400, format!("安装失败：{error}")),
            Err(error) => management_error(500, format!("插件安装任务中断：{error}")),
        };
    }
    let prepared = match tokio::task::spawn_blocking(move || {
        plugin_host::prepare_pack(&bytes, expected_id.as_deref(), expected_version.as_deref(), false)
    })
    .await
    {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(error)) => return management_error(400, error),
        Err(error) => return management_error(500, format!("插件校验任务中断：{error}")),
    };
    let preview = prepared.preview();
    if query.expected_sha256.as_deref().is_some_and(|expected| preview["sha256"].as_str() != Some(expected)) {
        return management_error(400, "插件包与预览时的内容不同，请重新选择文件");
    }
    if query.preview {
        return ok_json(json!({ "preview": preview }));
    }
    if query.background {
        return match plugin_host::operations::start_prepared(prepared) {
            Ok(operation) => ok_json(json!({ "operation": operation })),
            Err(error) => management_error(400, format!("安装失败：{error}")),
        };
    }
    match plugin_host::operations::install_prepared(prepared).await {
        Ok(result) => ok_json(result),
        Err(error) => management_error(400, format!("安装失败：{error}")),
    }
}

async fn change_pack(id: &str, change: plugin_host::operations::PackChange) -> Response {
    match plugin_host::operations::change(id.to_string(), change).await {
        Ok(result) => ok_json(result),
        Err(error) => management_error(error.status_code, error.message),
    }
}

pub async fn reload(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    if id.is_empty() { return management_error(400, "缺少插件包 id"); }
    if external_plugins::is_external_plugin(id) {
        let id = id.to_string();
        return match tokio::task::spawn_blocking(move || external_plugins::restart(&id)).await {
            Ok(Ok(())) => ok_json(plugin_host::management_snapshot_with_packs(&plugin_host::list_packs())),
            Ok(Err(error)) => management_error(400, error),
            Err(error) => management_error(500, format!("外部插件重载任务中断：{error}")),
        };
    }
    change_pack(id, plugin_host::operations::PackChange::Reload).await
}

pub async fn export_pack(axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    let pack_id = id.trim().to_string();
    if pack_id.is_empty() {
        return management_error(400, "缺少插件包 id");
    }
    match tokio::task::spawn_blocking(move || plugin_host::export::export_pack_zip(&pack_id)).await {
        Ok(Ok((filename, bytes))) => {
            ok_json(plugin_host::export::export_zip_json(filename, bytes))
        }
        Ok(Err(error)) => management_error(400, error),
        Err(error) => management_error(500, format!("插件导出任务中断：{error}")),
    }
}

pub async fn uninstall(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    if id.is_empty() {
        return management_error(400, "缺少插件包 id");
    }
    if external_plugins::is_external_plugin(id) {
        let id = id.to_string();
        return match tokio::task::spawn_blocking(move || external_plugins::uninstall(&id)).await {
            Ok(Ok(())) => ok_json(plugin_host::management_snapshot_with_packs(&plugin_host::list_packs())),
            Ok(Err(error)) => management_error(400, error),
            Err(error) => management_error(500, format!("外部插件卸载任务中断：{error}")),
        };
    }
    change_pack(id, plugin_host::operations::PackChange::Uninstall).await
}

pub async fn set_enabled(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    let Some(enabled) = payload["enabled"].as_bool() else {
        return management_error(400, "缺少 enabled 布尔值");
    };
    if id.is_empty() {
        return management_error(400, "缺少插件包 id");
    }
    if external_plugins::is_external_plugin(id) {
        let id = id.to_string();
        return match tokio::task::spawn_blocking(move || external_plugins::set_enabled(&id, enabled)).await {
            Ok(Ok(())) => ok_json(plugin_host::management_snapshot_with_packs(&plugin_host::list_packs())),
            Ok(Err(error)) => management_error(400, error),
            Err(error) => management_error(500, format!("外部插件启停任务中断：{error}")),
        };
    }
    change_pack(id, plugin_host::operations::PackChange::Enabled(enabled)).await
}

pub async fn set_provider(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return management_error(400, error.message),
    };
    let id = payload["id"].as_str().unwrap_or("").trim();
    let provider = payload["provider"].as_str().unwrap_or("").trim();
    let Some(enabled) = payload["enabled"].as_bool() else {
        return management_error(400, "缺少 enabled 布尔值");
    };
    if id.is_empty() || provider.is_empty() {
        return management_error(400, "缺少插件包 id 或提供商 id");
    }
    change_pack(id, plugin_host::operations::PackChange::Provider {
        id: provider.to_string(), enabled,
    }).await
}

pub async fn check_update() -> Response {
    let (official_res, _) = tokio::join!(
        plugin_host::catalog::refresh(true),
        plugin_host::third_party::catalog::refresh_all(true),
    );
    let mut result = plugin_host::catalog::updates();
    let packs = plugin_host::list_packs();
    let states = crate::server::core::task_state::read_all().unwrap_or_default();
    let third_party_updates = plugin_host::third_party::catalog::updates_for_packs(&packs, &states);
    if let Some(items) = result["updates"].as_array_mut() {
        for item in items.iter_mut() {
            if let Some(id) = item["id"].as_str() {
                if let Some(override_entry) = third_party_updates.get(id) {
                    *item = override_entry.clone();
                }
            }
        }
    }
    if let Err(error) = official_res {
        result["error"] = json!(true);
        result["reason"] = json!(error);
    }
    ok_json(result)
}

pub async fn run_update(body: Bytes) -> Response {
    start_operation(body, "update").await
}

pub async fn install_from_release(body: Bytes) -> Response {
    start_operation(body, "install").await
}

async fn start_operation(body: Bytes, action: &str) -> Response {
    let payload = if body.is_empty() {
        json!({})
    } else {
        match parse_body(&body) {
            Ok(payload) => payload,
            Err(error) => return management_error(400, error.message),
        }
    };
    let default_id = plugin_host::list_packs()
        .first()
        .map(|pack| pack.id.clone())
        .unwrap_or_else(|| "agent2api-providers".to_string());
    let id = payload["id"].as_str().unwrap_or(&default_id);
    let current = plugin_host::host_target();
    let target = payload["target"].as_str().unwrap_or(&current);
    match plugin_host::operations::start(id, action, target).await {
        Ok(operation) => ok_json(json!({ "operation": operation })),
        Err(error) => management_error(400, error),
    }
}

pub async fn release() -> Response {
    plugin_host::script::refresh_catalog();
    plugin_host::script::icons::wake(true);
    let (official_res, _) = tokio::join!(
        plugin_host::catalog::refresh(true),
        plugin_host::third_party::catalog::refresh_all(true),
    );
    match official_res {
        Ok(result) => ok_json(result),
        Err(error) => {
            let mut result = plugin_host::catalog::snapshot();
            result["error"] = json!(true);
            result["reason"] = json!(error);
            ok_json(result)
        }
    }
}

fn pack_size_error() -> String {
    format!(
        "插件包必须为非空且不超过 {} MiB 的 zip",
        MAX_PACK_BYTES / (1024 * 1024)
    )
}

fn upload_size_error() -> String {
    format!(
        "插件包必须为非空且不超过 {} MiB 的 zip",
        MAX_EXTERNAL_PACK_BYTES / (1024 * 1024)
    )
}

fn pack_bytes(body: &[u8]) -> Result<Vec<u8>, String> {
    if body.is_empty() {
        return Err("请求体是空的：请选择插件包 zip 后重试".to_string());
    }
    if body.starts_with(b"PK") {
        if body.len() > MAX_EXTERNAL_PACK_BYTES {
            return Err(upload_size_error());
        }
        return Ok(body.to_vec());
    }
    if body.len() > MAX_PACK_UPLOAD_BYTES {
        return Err(upload_size_error());
    }
    let payload = parse_body(body).map_err(|_| "请求体既不是 zip 也不是 JSON".to_string())?;
    let encoded = payload
        .get("packB64")
        .or_else(|| payload.get("fileB64"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "缺少 packB64".to_string())?;
    let encoded = encoded
        .split_once("base64,")
        .map(|(_, text)| text)
        .unwrap_or(encoded)
        .trim();
    // decode 会先为输出分配内存；按编码长度与 padding 预检，实际字节仍在解码后复核。
    if encoded.len() > MAX_EXTERNAL_BASE64_BYTES {
        return Err(upload_size_error());
    }
    let padding = encoded
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'=')
        .take(2)
        .count();
    let estimated =
        (encoded.len() / 4 * 3 + encoded.len() % 4 * 3 / 4).saturating_sub(padding);
    if estimated > MAX_EXTERNAL_PACK_BYTES {
        return Err(upload_size_error());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| format!("插件包内容不是合法 base64：{error}"))?;
    if bytes.is_empty() || bytes.len() > MAX_EXTERNAL_PACK_BYTES {
        return Err(upload_size_error());
    }
    Ok(bytes)
}
