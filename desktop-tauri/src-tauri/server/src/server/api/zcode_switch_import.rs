//! `zcode-switch` 批量导入与 `enc:v1` / `.zsb` 凭据预处理接口。
//!
//! 两条入口共用同一条落库链（始终调用真实 `zcode` / `zcode-intl` WASM 插件做归一化与去重）：
//!   1. `GET /api/import/zcode-switch` + `POST /api/import/zcode-switch`
//!      扫描并批量导入本机 `~/.zcode-switch/accounts/*.json`；
//!   2. `POST /api/accounts`（针对 `zcode` / `zcode-intl` 的拦截前置）
//!      用户拖入或粘贴 `.zsb` 加密导出包、`zcode-accounts-bundle` 批量包或含本机 `enc:v1:` 的单账号 JSON 时，
//!      在此解封/解密后交回真实 WASM 插件批量或单条落库。

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Value};

use super::accounts::{parse_json_body, proxy_error, store_error};
use crate::server::core::import_zcode_switch::{self as zsw, ZCODE_CN_PROVIDER, ZCODE_INTL_PROVIDER};
use crate::server::core::proxies::{normalize_account_proxy, resolve_account_proxy, ResolvedProxy};
use crate::server::errors::management_error;
use crate::server::http::ok_json;
use crate::server::logging;
use crate::server::ServerState;

#[derive(Deserialize, Default)]
pub struct ScanQuery {
    provider: Option<String>,
}

struct PreparedProxy {
    config: Option<Value>,
    selected: Option<ResolvedProxy>,
    direct: bool,
}

fn prepare_proxy(payload: &Value) -> Result<PreparedProxy, Response> {
    let config = match payload.get("proxy") {
        Some(value) if !value.is_null() && !value.is_object() => {
            return Err(management_error(
                400,
                "账号代理配置必须是对象或 null，未回退直连",
            ));
        }
        Some(value) => match normalize_account_proxy(value) {
            Ok(config) => Some(config.unwrap_or(Value::Null)),
            Err(error) => return Err(proxy_error(error)),
        },
        None => None,
    };
    let selected = match config.as_ref() {
        None => None,
        Some(cfg)
            if cfg.is_null()
                || crate::server::core::proxies::is_direct_config(Some(cfg))
                || crate::server::core::proxies::is_system_proxy_config(Some(cfg)) =>
        {
            None
        }
        Some(cfg) => {
            if crate::server::core::proxies::is_rotate_config(cfg) {
                return Err(management_error(
                    400,
                    "添加标准账号不支持轮询代理，请选择系统代理、直连或一条代理",
                ));
            }
            let Some(resolution) = resolve_account_proxy(Some(cfg)) else {
                return Err(management_error(400, "账号代理未能解析，未回退直连"));
            };
            if resolution.error().is_some() {
                return Err(management_error(
                    400,
                    "账号代理无法解析，请检查所选代理是否存在且已启用；未回退直连",
                ));
            }
            match ResolvedProxy::from_json(&resolution.to_json()) {
                Ok(Some(proxy)) => Some(proxy),
                _ => {
                    return Err(management_error(
                        400,
                        "账号代理出口无效，请检查主机与端口；未回退直连",
                    ));
                }
            }
        }
    };
    let direct = crate::server::core::proxies::is_direct_config(config.as_ref());
    Ok(PreparedProxy {
        config,
        selected,
        direct,
    })
}

enum OneOutcome {
    Added { id: String, account: Value, proxy_saved: bool },
    Updated { id: String, account: Value, proxy_saved: bool },
}

async fn import_one_via_plugin(
    state: &ServerState,
    provider: &str,
    doc: &Value,
    file_name: Option<String>,
    import_name: Option<&str>,
    outer_payload: &Value,
    proxy: &PreparedProxy,
) -> Result<OneOutcome, (i32, String)> {
    if crate::server::core::providers::availability::is_suspended(provider) {
        return Err((503, "该提供商已暂停接入，暂不支持添加账号".to_string()));
    }
    if !crate::server::core::providers::is_executable_provider(provider) {
        return Err((
            503,
            format!("请先安装并启用「{}」插件", zsw::provider_label(provider)),
        ));
    }
    let Some(adapter) = crate::server::core::providers::adapter::adapter_by_id(provider) else {
        return Err((503, format!("提供商执行体尚未就绪：{provider}")));
    };
    let account_source = if crate::server::core::plugin_host::serves_provider(provider) {
        "plugin"
    } else {
        "builtin"
    };
    let content = serde_json::to_string(doc)
        .map_err(|_| (400, "凭据 JSON 序列化失败".to_string()))?;
    let wire_proxy = proxy
        .selected
        .as_ref()
        .map(|p| agent2api_provider_protocol::WireProxy {
            protocol: p.protocol.clone(),
            host: p.host.clone(),
            port: p.port,
            username: p.username.clone(),
            password: p.password.clone(),
        });
    let input = agent2api_provider_protocol::NormalizeInput {
        provider: provider.to_string(),
        source: agent2api_provider_protocol::NormalizeSource::FileText { content, file_name },
        name: import_name.map(str::to_string),
        proxy: wire_proxy,
    };
    let account = crate::server::core::plugin_host::account_egress::scope_selection(
        provider,
        "",
        proxy.selected.clone(),
        proxy.direct,
        crate::server::core::plugin_host::wasm::desktop_credentials::supplied_scope(
            true,
            crate::server::core::plugin_host::wasm::desktop_credentials::import_scope(
                provider,
                false,
                adapter.normalize_account(&state.store, input),
            ),
        ),
    )
    .await
    .map_err(|error| (error.status_code, error.message))?;

    let identity = account.identity.clone();
    let existed = !identity.is_empty()
        && state
            .store()
            .account_id_of_identity(provider, &identity)
            .is_some();
    let name = account
        .public
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .or(import_name)
        .unwrap_or(adapter.label());
    let (record, proxy_saved) = state
        .store()
        .plugin_upsert_account_with_source_and_proxy(
            &identity,
            provider,
            name,
            &account.secret,
            &account.public,
            account.desktop,
            account_source,
            proxy.config.as_ref(),
        )
        .map_err(|message| (500, message))?;
    let imported_id = record
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut saved_account = record;
    if !imported_id.is_empty() {
        match state
            .store()
            .apply_initial_account_settings(&imported_id, outer_payload, true)
        {
            Ok(Some(updated)) => saved_account = updated,
            Ok(None) => {}
            Err(error) => return Err((error.status_code, error.message)),
        }
        crate::server::core::providers::subscriptions::refresh_after_account_saved(
            state.store().clone(),
            provider,
            &imported_id,
        );
    }
    Ok(if existed {
        OneOutcome::Updated {
            id: imported_id,
            account: saved_account,
            proxy_saved,
        }
    } else {
        OneOutcome::Added {
            id: imported_id,
            account: saved_account,
            proxy_saved,
        }
    })
}

fn bundle_password_of(payload: &Value) -> String {
    for candidate in [
        payload.get("bundlePassword"),
        payload.get("zcodeSwitchPassword"),
        payload.get("password"),
        payload.get("inputs").and_then(|v| v.get("bundlePassword")),
        payload.get("inputs").and_then(|v| v.get("password")),
    ] {
        if let Some(raw) = candidate.and_then(Value::as_str) {
            if !raw.trim().is_empty() {
                return raw.to_string();
            }
        }
    }
    String::new()
}

fn extract_raw_text(payload: &Value) -> Option<(String, Option<String>)> {
    if let Some(content) = payload
        .get("authFileContent")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some((
            content.to_string(),
            payload
                .get("authFileName")
                .and_then(Value::as_str)
                .map(str::to_string),
        ));
    }
    if let Some(content) = payload
        .get("inputs")
        .and_then(|v| v.get("credentialJson"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some((content.to_string(), None));
    }
    if let Some(content) = payload
        .get("credentialJson")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some((content.to_string(), None));
    }
    None
}

async fn run_batch_items(
    state: &ServerState,
    target_provider: Option<&str>,
    items: Vec<(String, Value, Option<&'static str>)>,
    outer_payload: &Value,
    single_remark: Option<&str>,
    proxy: &PreparedProxy,
) -> Response {
    let total = items.len();
    let mut added: usize = 0;
    let mut updated: usize = 0;
    let mut other_provider_skipped: usize = 0;
    let mut failures: Vec<Value> = Vec::new();
    let mut imported_ids: Vec<String> = Vec::new();

    let allow_single_remark = total == 1;
    for (label, doc, detected) in items {
        let effective_provider = match (target_provider, detected) {
            (Some(target), Some(actual)) if target != actual => {
                other_provider_skipped += 1;
                continue;
            }
            (Some(target), _) => target,
            (None, Some(actual)) => actual,
            (None, None) => ZCODE_CN_PROVIDER,
        };
        let remark = if allow_single_remark {
            single_remark
        } else {
            None
        };
        match import_one_via_plugin(
            state,
            effective_provider,
            &doc,
            Some(label.clone()),
            remark,
            outer_payload,
            proxy,
        )
        .await
        {
            Ok(OneOutcome::Added { id, .. }) => {
                added += 1;
                if !id.is_empty() {
                    imported_ids.push(id);
                }
            }
            Ok(OneOutcome::Updated { id, .. }) => {
                updated += 1;
                if !id.is_empty() {
                    imported_ids.push(id);
                }
            }
            Err((_, message)) => {
                logging::log("[Accounts]", &format!("❌ zcode-switch 导入失败（{label}）：{message}"));
                failures.push(json!({ "id": label, "message": message }));
            }
        }
    }

    if added == 0 && updated == 0 && failures.is_empty() && other_provider_skipped > 0 {
        let target_label = target_provider
            .map(zsw::provider_label)
            .unwrap_or("当前提供商");
        let other_label = if target_provider == Some(ZCODE_INTL_PROVIDER) {
            zsw::provider_label(ZCODE_CN_PROVIDER)
        } else {
            zsw::provider_label(ZCODE_INTL_PROVIDER)
        };
        return management_error(
            400,
            format!(
                "导入文件中没有属于「{target_label}」的账号（已忽略 {other_provider_skipped} 个「{other_label}」账号），请切换到「{other_label}」后再导入"
            ),
        );
    }

    let mut response = json!({
        "batch": true,
        "total": total,
        "added": added,
        "updated": updated,
        "skipped": 0,
        "otherProviderSkipped": other_provider_skipped,
        "failed": failures.len(),
        "errors": failures,
        "importedIds": imported_ids,
        "created": added > 0,
        "proxySaved": true,
        "account": Value::Null,
    });
    if !imported_ids.is_empty() {
        super::account_import_setup::complete(state, &imported_ids, &mut response).await;
        if let Some(first_id) = imported_ids.first() {
            response["account"] = state
                .store()
                .plugin_account(first_id)
                .and_then(|record| record.get("public").cloned())
                .unwrap_or(Value::Null);
        }
    }
    response["list"] = state.store().list_visible_accounts();
    ok_json(response)
}

/// 在 `POST /api/accounts` 入口预处理 ZCode 的 `.zsb` / `zcode-accounts-bundle` / 本机 `enc:v1:` 文件。
/// 非上述形态返回 `None`，原样交回常规插件添加流程。
pub async fn maybe_handle_zcode_post(
    state: &ServerState,
    provider: &str,
    payload: &Value,
    import_name: Option<&str>,
) -> Option<Response> {
    if !zsw::is_zcode_provider(provider) {
        return None;
    }
    let (raw_text, file_name) = extract_raw_text(payload)?;
    let parsed: Value = serde_json::from_str(raw_text.trim()).ok()?;

    if zsw::is_sealed_bundle(&parsed) {
        let proxy = match prepare_proxy(payload) {
            Ok(p) => p,
            Err(response) => return Some(response),
        };
        let password = bundle_password_of(payload);
        let decrypted_bundle = match zsw::open_sealed_bundle(&parsed, &password) {
            Ok(v) => v,
            Err((status, msg)) => return Some(management_error(status, msg)),
        };
        let items = match zsw::extract_bundle_items(&decrypted_bundle) {
            Ok(list) => list,
            Err(msg) => return Some(management_error(400, msg)),
        };
        let tagged = items
            .into_iter()
            .enumerate()
            .map(|(index, doc)| {
                let label = doc
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("账号 {}", index + 1));
                let detected = zsw::detect_provider(&doc);
                (label, doc, detected)
            })
            .collect();
        return Some(run_batch_items(state, Some(provider), tagged, payload, import_name, &proxy).await);
    }

    if zsw::is_plain_bundle(&parsed) {
        let proxy = match prepare_proxy(payload) {
            Ok(p) => p,
            Err(response) => return Some(response),
        };
        let items = match zsw::extract_bundle_items(&parsed) {
            Ok(list) => list,
            Err(msg) => return Some(management_error(400, msg)),
        };
        let tagged = items
            .into_iter()
            .enumerate()
            .map(|(index, doc)| {
                let label = doc
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("账号 {}", index + 1));
                let detected = zsw::detect_provider(&doc);
                (label, doc, detected)
            })
            .collect();
        return Some(run_batch_items(state, Some(provider), tagged, payload, import_name, &proxy).await);
    }

    if zsw::has_enc_v1_fields(&parsed) {
        let proxy = match prepare_proxy(payload) {
            Ok(p) => p,
            Err(response) => return Some(response),
        };
        let (decrypted, _, _) = zsw::decrypt_zcode_document(&parsed);
        return Some(
            match import_one_via_plugin(
                state,
                provider,
                &decrypted,
                file_name,
                import_name,
                payload,
                &proxy,
            )
            .await
            {
                Ok(outcome) => {
                    let (id, account, created, proxy_saved) = match outcome {
                        OneOutcome::Added { id, account, proxy_saved } => (id, account, true, proxy_saved),
                        OneOutcome::Updated { id, account, proxy_saved } => (id, account, false, proxy_saved),
                    };
                    let mut result = json!({
                        "account": account,
                        "created": created,
                        "proxySaved": proxy_saved,
                    });
                    if !id.is_empty() {
                        super::account_import_setup::complete(state, &[id.clone()], &mut result).await;
                        if let Some(record) = state.store().plugin_account(&id) {
                            result["account"] = record.get("public").cloned().unwrap_or(Value::Null);
                        }
                    }
                    result["list"] = state.store().list_visible_accounts();
                    ok_json(result)
                }
                Err((status, msg)) => {
                    logging::log("[Accounts]", &format!("❌ {msg}"));
                    management_error(status, msg)
                }
            },
        );
    }

    None
}

/// `GET /api/import/zcode-switch`：扫描本机 `~/.zcode-switch/accounts/*.json`。
pub async fn scan_zcode_switch(
    State(state): State<ServerState>,
    Query(query): Query<ScanQuery>,
) -> Response {
    let filter = query
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| zsw::is_zcode_provider(p))
        .map(str::to_string);
    let store = state.store().clone();
    match crate::server::core::blocking::run(move || {
        zsw::scan_local(&store, filter.as_deref())
    })
    .await
    {
        Ok(value) => ok_json(value),
        Err(_) => management_error(500, "扫描本机 zcode-switch 账号失败"),
    }
}

/// `POST /api/import/zcode-switch`：按选中的账号 ID 批量导入本机 `zcode-switch` 凭证。
pub async fn import_zcode_switch(State(state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_json_body(&body, "请求内容不是有效 JSON") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let target_provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty());
    if let Some(p) = target_provider {
        if !zsw::is_zcode_provider(p) {
            return management_error(400, "provider 必须是 zcode 或 zcode-intl");
        }
    }
    let mut ids: Vec<String> = Vec::new();
    if let Some(arr) = payload.get("ids").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    if ids.is_empty() {
        return management_error(400, "请先勾选要导入的 zcode-switch 账号");
    }
    if ids.len() > 200 {
        return management_error(400, "单次最多批量导入 200 个账号");
    }
    if let Err(error) =
        crate::server::core::account_store::AccountStore::validate_initial_settings_patch(
            target_provider.unwrap_or(ZCODE_CN_PROVIDER),
            &payload,
        )
    {
        return store_error(error);
    }
    let proxy = match prepare_proxy(&payload) {
        Ok(p) => p,
        Err(response) => return response,
    };

    let loaded = match crate::server::core::blocking::run(move || {
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            let entry = zsw::load_local_account(&id);
            results.push((id, entry));
        }
        results
    })
    .await
    {
        Ok(list) => list,
        Err(_) => return management_error(500, "读取本机 zcode-switch 账号文件中断"),
    };

    let mut ready_items = Vec::new();
    let mut pre_failures: Vec<Value> = Vec::new();
    for (id, entry) in loaded {
        match entry {
            Ok((doc, detected)) => {
                let label = doc
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or(id);
                ready_items.push((label, doc, detected));
            }
            Err((_, msg)) => {
                pre_failures.push(json!({ "id": id, "message": msg }));
            }
        }
    }
    if ready_items.is_empty() {
        let message = pre_failures
            .first()
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("未能读取任何可导入的 zcode-switch 账号");
        return management_error(400, message);
    }

    let mut resp_items = Vec::new();
    for item in ready_items {
        resp_items.push(item);
    }
    let total_requested = resp_items.len() + pre_failures.len();
    let mut added: usize = 0;
    let mut updated: usize = 0;
    let mut other_provider_skipped: usize = 0;
    let mut failures = pre_failures;
    let mut imported_ids: Vec<String> = Vec::new();

    for (label, doc, detected) in resp_items {
        let effective_provider = match (target_provider, detected) {
            (Some(target), Some(actual)) if target != actual => {
                other_provider_skipped += 1;
                continue;
            }
            (Some(target), _) => target,
            (None, Some(actual)) => actual,
            (None, None) => ZCODE_CN_PROVIDER,
        };
        match import_one_via_plugin(
            &state,
            effective_provider,
            &doc,
            Some(label.clone()),
            None,
            &payload,
            &proxy,
        )
        .await
        {
            Ok(OneOutcome::Added { id, .. }) => {
                added += 1;
                if !id.is_empty() {
                    imported_ids.push(id);
                }
            }
            Ok(OneOutcome::Updated { id, .. }) => {
                updated += 1;
                if !id.is_empty() {
                    imported_ids.push(id);
                }
            }
            Err((_, message)) => {
                logging::log(
                    "[Accounts]",
                    &format!("❌ zcode-switch 批量导入失败（{label}）：{message}"),
                );
                failures.push(json!({ "id": label, "message": message }));
            }
        }
    }

    let mut response = json!({
        "batch": true,
        "total": total_requested,
        "added": added,
        "updated": updated,
        "skipped": 0,
        "otherProviderSkipped": other_provider_skipped,
        "failed": failures.len(),
        "errors": failures,
        "importedIds": imported_ids,
        "created": added > 0,
        "proxySaved": true,
        "account": Value::Null,
    });
    if !imported_ids.is_empty() {
        super::account_import_setup::complete(&state, &imported_ids, &mut response).await;
        if let Some(first_id) = imported_ids.first() {
            response["account"] = state
                .store()
                .plugin_account(first_id)
                .and_then(|record| record.get("public").cloned())
                .unwrap_or(Value::Null);
        }
    }
    response["list"] = state.store().list_visible_accounts();
    ok_json(response)
}
