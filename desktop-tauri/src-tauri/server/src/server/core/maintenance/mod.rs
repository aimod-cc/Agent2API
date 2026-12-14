//! 凭证维护、模型目录更新及更新检查等自动维护任务的执行记录；后台排期沿用原任务标识。

pub mod storage;
pub mod tasks;
pub mod types;

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::server::config;
use crate::server::core::{
    account_store::AccountStore, credential_maintenance, model_meta, plugin_host, providers,
    task_state, update,
};
use crate::server::logging;
use types::{Detail, Item};

pub const CREDENTIAL: &str = config::KEY_CREDENTIAL_MAINTENANCE;
pub const ACCOUNT_WARMUP: &str = crate::server::core::account_warmup::TASK_ID;
pub const MODEL: &str = config::KEY_MODEL_REFRESH;
pub const UPDATE_CHECK: &str = config::KEY_UPDATE_CHECK;
pub const PLUGIN_CATALOG: &str = "pluginCatalogCheck";
pub const MAGPIE_PLUGIN: &str = config::KEY_MAGPIE_PLUGIN_CHECK;
pub const ALL_TASKS: [&str; 6] = [CREDENTIAL, ACCOUNT_WARMUP, MODEL, UPDATE_CHECK, PLUGIN_CATALOG, MAGPIE_PLUGIN];

pub struct Request {
    pub task_id: String,
    pub source: &'static str,
    pub accounts: Map<String, Value>,
    pub providers: Option<Vec<String>>,
    pub account_ids: Option<Vec<String>>,
    pub forced_account_ids: Vec<String>,
    pub metadata: bool,
    pub retry_of: Option<String>,
}

impl Request {
    pub fn full(task_id: &str, manual: bool) -> Self {
        Self {
            task_id: task_id.to_string(),
            source: if manual { "manual" } else { "automatic" },
            accounts: Map::new(),
            providers: None,
            account_ids: None,
            forced_account_ids: Vec::new(),
            metadata: task_id == MODEL,
            retry_of: None,
        }
    }
}

pub fn interval(task_id: &str) -> i64 {
    let settings = config::scheduled_settings();
    let minutes = match task_id {
        CREDENTIAL => settings.credential_maintenance.interval,
        MODEL => settings.model_refresh.interval,
        UPDATE_CHECK => settings.update_check.interval,
        PLUGIN_CATALOG => plugin_host::settings::current().interval,
        MAGPIE_PLUGIN => settings.magpie_plugin_check.interval,
        _ => settings.model_refresh.interval,
    };
    minutes.max(1) * 60_000
}

const SUMMARY_FAILURE_PREVIEW_LIMIT: usize = 3;
const SUMMARY_FAILURE_REASON_MAX_CHARS: usize = 120;

fn non_empty_trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn compact_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn compact_failure_reason(message: Option<&str>) -> String {
    let safe = message
        .map(types::safe_message)
        .map(|text| compact_text(&text))
        .unwrap_or_default();
    if safe.is_empty() {
        return "未知原因".to_string();
    }
    if safe.chars().count() <= SUMMARY_FAILURE_REASON_MAX_CHARS {
        return safe;
    }
    let truncated: String = safe
        .chars()
        .take(SUMMARY_FAILURE_REASON_MAX_CHARS.saturating_sub(1))
        .collect();
    format!("{truncated}…")
}

fn failure_target(task_id: &str, item: &Item) -> String {
    let provider = non_empty_trimmed(Some(item.provider_label.as_str()))
        .or_else(|| non_empty_trimmed(Some(item.provider.as_str())))
        .map(types::safe_message)
        .map(|text| compact_text(&text))
        .filter(|text| !text.is_empty());
    let account = non_empty_trimmed(item.account_name.as_deref())
        .or_else(|| non_empty_trimmed(item.account_id.as_deref()))
        .map(types::safe_message)
        .map(|text| compact_text(&text))
        .filter(|text| !text.is_empty());

    if task_id == CREDENTIAL {
        return match (provider, account) {
            (Some(provider), Some(account)) => format!("{provider}（{account}）"),
            (Some(provider), None) => provider,
            (None, Some(account)) => account,
            (None, None) => "未知账号".to_string(),
        };
    }

    provider
        .or(account)
        .unwrap_or_else(|| "未知项".to_string())
}

fn append_failure_details(text: &mut String, detail: &Detail) {
    let run = &detail.run;
    if run.failed == 0 {
        return;
    }
    // 仅计数时只看系统日志无法定位故障对象与原因，因此补充前 3 个失败项的简要说明
    // （单行化并限制单条长度，避免多行报错或超长 HTML 把其余失败项及日志截断）。
    let parts: Vec<String> = detail
        .results
        .iter()
        .filter(|item| item.status == "failed")
        .take(SUMMARY_FAILURE_PREVIEW_LIMIT)
        .map(|item| {
            let who = failure_target(&run.task_id, item);
            let why = compact_failure_reason(item.message.as_deref());
            format!("{who}: {why}")
        })
        .collect();
    if parts.is_empty() {
        return;
    }
    text.push_str(&format!("；失败详情：{}", parts.join("；")));
    if run.failed > parts.len() {
        text.push_str(&format!(" 等共 {} 项", run.failed));
    }
}

pub fn summary(detail: &Detail) -> String {
    let run = &detail.run;
    if run.task_id == UPDATE_CHECK {
        if let Some(message) = detail.results.first().and_then(|item| item.message.as_deref()) {
            return message.to_string();
        }
    }
    let unit = match run.task_id.as_str() {
        CREDENTIAL => "个账号",
        MODEL => "家提供商",
        PLUGIN_CATALOG => "个插件",
        _ => "项",
    };
    let mut text = format!(
        "成功 {} {unit}，跳过 {}，失败 {}",
        run.refreshed, run.skipped, run.failed
    );
    if let Some(metadata) = &run.metadata {
        if run.task_id == PLUGIN_CATALOG {
            if let Some(message) = metadata.message.as_deref() {
                text.push_str(&format!("；{message}"));
            }
        } else {
            match metadata.status.as_str() {
                "refreshed" => text.push_str(&format!(
                    "；models.dev 已更新 {} 条",
                    metadata.count.unwrap_or(0)
                )),
                "failed" => text.push_str(&format!(
                    "；models.dev 更新失败：{}",
                    compact_failure_reason(metadata.message.as_deref())
                )),
                _ => (),
            }
        }
    }
    append_failure_details(&mut text, detail);
    text
}

enum PreparedTask {
    Standard(task_state::RunGuard, storage::Recorder),
    UpdateCheck(task_state::RunGuard, storage::Recorder),
    PluginCatalog(
        String,
        config::UpdateChannels,
        bool,
        task_state::RunGuard,
        storage::Recorder,
    ),
    MagpiePlugin(task_state::RunGuard, storage::Recorder),
}

fn claim_deferred(manual: bool, state: &task_state::TaskState) -> String {
    if manual {
        state.waiting_message_bypassing()
    } else {
        state.waiting_message()
    }
}

fn prepare_task(request: &Request, manager: &update::UpdateManager) -> Result<PreparedTask, String> {
    let manual = request.source == "manual";
    let backoff = if manual {
        task_state::ManualBackoff::Bypass
    } else {
        task_state::ManualBackoff::Respect
    };
    match request.task_id.as_str() {
        CREDENTIAL | MODEL => {
            let guard = match task_state::claim(&request.task_id, interval(&request.task_id), manual, backoff, 1000)? {
                task_state::Claim::Acquired(guard) => guard,
                task_state::Claim::Deferred(state) => return Err(claim_deferred(manual, &state)),
            };
            let recorder = storage::Recorder::start(&request.task_id, request.source, request.retry_of.as_deref())?;
            Ok(PreparedTask::Standard(guard, recorder))
        }
        UPDATE_CHECK => {
            let guard = match manager.claim_check(update::CURRENT_VERSION, manual)? {
                task_state::Claim::Acquired(guard) => guard,
                task_state::Claim::Deferred(state) => return Err(claim_deferred(manual, &state)),
            };
            let recorder = storage::Recorder::start(&request.task_id, request.source, request.retry_of.as_deref())?;
            Ok(PreparedTask::UpdateCheck(guard, recorder))
        }
        PLUGIN_CATALOG => {
            let (channel_key, channels, claim) = plugin_host::catalog::claim_refresh(manual)?;
            let guard = match claim {
                task_state::Claim::Acquired(guard) => guard,
                task_state::Claim::Deferred(state) => return Err(claim_deferred(manual, &state)),
            };
            let recorder = storage::Recorder::start(&request.task_id, request.source, request.retry_of.as_deref())?;
            Ok(PreparedTask::PluginCatalog(channel_key, channels, manual, guard, recorder))
        }
        MAGPIE_PLUGIN => {
            let guard = match task_state::claim(&request.task_id, interval(&request.task_id), manual, backoff, 1000)? {
                task_state::Claim::Acquired(guard) => guard,
                task_state::Claim::Deferred(state) => return Err(claim_deferred(manual, &state)),
            };
            let recorder = storage::Recorder::start(&request.task_id, request.source, request.retry_of.as_deref())?;
            Ok(PreparedTask::MagpiePlugin(guard, recorder))
        }
        _ => Err("未知的维护任务".to_string()),
    }
}

fn prepare(request: &Request) -> Result<(task_state::RunGuard, storage::Recorder), String> {
    if !matches!(request.task_id.as_str(), CREDENTIAL | MODEL) {
        return Err("未知的维护任务".to_string());
    }
    let manual = request.source == "manual";
    let backoff = if manual {
        task_state::ManualBackoff::Bypass
    } else {
        task_state::ManualBackoff::Respect
    };
    let guard = match task_state::claim(
        &request.task_id,
        interval(&request.task_id),
        manual,
        backoff,
        1000,
    )? {
        task_state::Claim::Acquired(guard) => guard,
        task_state::Claim::Deferred(state) => return Err(claim_deferred(manual, &state)),
    };
    let recorder = storage::Recorder::start(
        &request.task_id,
        request.source,
        request.retry_of.as_deref(),
    )?;
    Ok((guard, recorder))
}

pub fn launch_with_update(
    store: AccountStore,
    manager: update::UpdateManager,
    request: Request,
) -> Result<Detail, String> {
    match prepare_task(&request, &manager)? {
        PreparedTask::Standard(guard, recorder) => {
            let started = Detail {
                run: recorder.run.clone(),
                results: Vec::new(),
            };
            crate::spawn_task(async move {
                let _ = crate::server::core::runtime_capacity::background_scope(complete(
                    &store, request, guard, recorder,
                ))
                .await;
            });
            Ok(started)
        }
        PreparedTask::UpdateCheck(guard, recorder) => {
            let started = Detail {
                run: recorder.run.clone(),
                results: Vec::new(),
            };
            crate::spawn_task(async move {
                let _ = crate::server::core::runtime_capacity::background_scope(
                    tasks::complete_update_check(&manager, guard, recorder),
                )
                .await;
            });
            Ok(started)
        }
        PreparedTask::PluginCatalog(channel_key, channels, manual, guard, recorder) => {
            let started = Detail {
                run: recorder.run.clone(),
                results: Vec::new(),
            };
            crate::spawn_task(async move {
                let _ = crate::server::core::runtime_capacity::background_scope(
                    tasks::complete_plugin_catalog(channel_key, channels, manual, guard, recorder),
                )
                .await;
            });
            Ok(started)
        }
        PreparedTask::MagpiePlugin(guard, recorder) => {
            let started = Detail {
                run: recorder.run.clone(),
                results: Vec::new(),
            };
            crate::spawn_task(async move {
                let _ = crate::server::core::runtime_capacity::background_scope(
                    tasks::complete_magpie_plugin(guard, recorder),
                )
                .await;
            });
            Ok(started)
        }
    }
}

pub async fn execute(store: &AccountStore, request: Request) -> Result<Detail, String> {
    let (guard, recorder) = prepare(&request)?;
    crate::server::core::runtime_capacity::background_scope(complete(store, request, guard, recorder)).await
}

async fn complete(
    store: &AccountStore,
    request: Request,
    guard: task_state::RunGuard,
    recorder: storage::Recorder,
) -> Result<Detail, String> {
    let manual = request.source == "manual";
    let snapshots = types::accounts(store);
    let raw = if request.task_id == CREDENTIAL {
        if request.forced_account_ids.is_empty() {
            credential_maintenance::refresh_selected_accounts(store, request.account_ids.as_deref())
                .await
        } else {
            credential_maintenance::refresh_accounts(
                store,
                request.account_ids.as_deref(),
                &request.forced_account_ids,
            )
            .await
        }
    } else if manual {
        providers::adapter::refresh_implemented_forced(
            store,
            &request.accounts,
            request.providers.as_deref(),
        )
        .await
    } else {
        providers::adapter::refresh_implemented(store).await
    };
    let mut items = raw
        .iter()
        .enumerate()
        .map(|(index, row)| types::item(row, index, &snapshots))
        .collect::<Vec<_>>();
    complete_missing_targets(&request, &snapshots, &mut items);
    let metadata = if request.task_id == MODEL && request.metadata {
        let started = std::time::Instant::now();
        let mut metadata = types::item(
            &model_meta::refresh(manual, interval(MODEL)).await,
            0,
            &HashMap::new(),
        );
        metadata.duration_ms = Some(started.elapsed().as_millis().min(i64::MAX as u128) as i64);
        Some(metadata)
    } else {
        None
    };
    let (refreshed, _, failed) = types::summary(&items);
    let metadata_failed = metadata
        .as_ref()
        .is_some_and(|item| item.status == "failed");
    let detail = recorder.finish(items, metadata);
    // 部分失败仍沿原排期维护其余账号，不能让一家故障拖住全部维护。
    let succeeded = failed == 0 || refreshed > 0;
    let note = detail
        .as_ref()
        .map(summary)
        .unwrap_or_else(|error| error.clone());
    let value = detail
        .as_ref()
        .ok()
        .map(|detail| json!({ "runId": detail.run.id }));
    let schedule = guard.finish(
        succeeded,
        note.clone(),
        value,
        0,
        interval(&request.task_id),
    );
    let task_name = if request.task_id == CREDENTIAL {
        "凭证维护"
    } else {
        "模型目录更新"
    };
    if request.task_id == CREDENTIAL || detail.is_err() {
        logging::verbose("[Maintenance]", &format!("{task_name}：{note}"));
    } else {
        logging::log_with_level(
            "[Maintenance]",
            &format!("{task_name}：{note}"),
            if failed > 0 || metadata_failed {
                "error"
            } else {
                "info"
            },
        );
    }
    if let Err(error) = &detail {
        logging::log_with_level("[Maintenance]", &types::safe_message(error), "error");
    }
    let schedule = schedule.map_err(|error| {
        let error = if detail.is_ok() {
            format!("维护结果已保存，但排期更新失败：{error}")
        } else {
            format!("维护排期更新失败：{error}")
        };
        logging::log_with_level("[Maintenance]", &types::safe_message(&error), "error");
        error
    });
    let detail = detail?;
    schedule?;
    Ok(detail)
}

fn complete_missing_targets(
    request: &Request,
    snapshots: &HashMap<String, types::AccountSnapshot>,
    items: &mut Vec<Item>,
) {
    if let Some(ids) = &request.account_ids {
        for id in ids {
            if items
                .iter()
                .any(|item| item.account_id.as_ref() == Some(id))
            {
                continue;
            }
            let raw =
                json!({ "id": id, "status": "skipped", "message": "账号已不存在，未执行维护" });
            items.push(types::item(&raw, items.len(), snapshots));
        }
    }
    if let Some(providers) = &request.providers {
        for provider in providers {
            if items.iter().any(|item| &item.provider == provider) {
                continue;
            }
            let raw = json!({ "provider": provider, "status": "skipped", "message": "提供商当前不可用，未执行目录更新" });
            items.push(types::item(&raw, items.len(), snapshots));
        }
    }
}

pub fn retry(
    store: AccountStore,
    manager: update::UpdateManager,
    run_id: &str,
    item_id: Option<&str>,
) -> Result<Detail, String> {
    let previous = storage::detail(run_id)?;
    if previous.run.status == "running" {
        return Err("该次维护尚未结束".to_string());
    }
    let mut request = Request::full(&previous.run.task_id, true);
    request.retry_of = Some(previous.run.id.clone());
    request.metadata = previous
        .run
        .metadata
        .as_ref()
        .is_some_and(|item| item.status == "failed")
        && item_id.is_none();
    let failed = previous
        .results
        .iter()
        .filter(|item| item.status == "failed" && item_id.is_none_or(|id| item.id == id))
        .collect::<Vec<_>>();
    if failed.is_empty() && !request.metadata {
        return Err("没有可重试的失败项".to_string());
    }
    if request.task_id == CREDENTIAL {
        request.account_ids = Some(
            failed
                .iter()
                .filter_map(|item| item.account_id.clone())
                .collect(),
        );
        request.forced_account_ids = failed
            .iter()
            .filter(|item| item.forced)
            .filter_map(|item| item.account_id.clone())
            .collect();
    } else if request.task_id == MODEL {
        request.providers = Some(failed.iter().map(|item| item.provider.clone()).collect());
        for item in &failed {
            // 重试仍点名原账号，账号被删或禁用时不能悄悄换成另一个账号。
            if let Some(id) = &item.account_id {
                request.accounts.insert(item.provider.clone(), json!(id));
            }
        }
    }
    launch_with_update(store, manager, request)
}

fn blocks_manual_refresh_when_relogin_flagged(provider: &str, account: &Value) -> bool {
    if account["needsRelogin"] != true || account["canSyncCredentials"] == true {
        return false;
    }
    // 订阅制账号（一次性轮换 refresh_token）、CodeArts（临时令牌与刷新授权独立）及无刷新能力的账号
    // 仍拦截手动刷新；其余支持刷新的账号允许用户显式手动刷新实测复核，避免误标后永久死锁。
    providers::subscriptions::contains(provider)
        || provider == "codearts"
        || account["canRefresh"] == false
}

pub async fn refresh_single(
    store: &AccountStore,
    adapter: &dyn providers::adapter::ProviderAdapter,
    id: &str,
) -> Result<String, crate::server::errors::GatewayError> {
    use crate::server::errors::GatewayError;
    let recorder = storage::Recorder::start(CREDENTIAL, "manual", None)
        .map_err(|error| GatewayError::with_status(503, error))?;
    let before = types::account(store, id);
    let started = std::time::Instant::now();
    let result = async {
        if let Some(account) = store.public_account_by_id(id) {
            if blocks_manual_refresh_when_relogin_flagged(adapter.provider_id(), &account) {
                let reason = account["needsReloginReason"].as_str()
                    .map(str::trim).filter(|reason| !reason.is_empty())
                    .unwrap_or("登录授权已失效，请重新登录；自动续期无法恢复已过期或已撤销的刷新令牌。");
                return Err(GatewayError::bad_request(reason).with_code("refresh_token_expired"));
            }
        }
        if providers::is_executable_provider(adapter.provider_id()) && !adapter.supports_refresh() {
            return Err(GatewayError::bad_request(format!(
                "{} 当前未接入 Token 续期，请重新登录或在账号设置中更新凭证。", adapter.label(),
            )).with_code("credential_refresh_unsupported"));
        }
        credential_maintenance::refresh_checked(store, adapter, id).await
    }.await;
    let after = types::account(store, id);
    let raw = json!({
        "id": id, "provider": store.account_provider_of(id).unwrap_or_default(),
        "status": if result.is_ok() { "refreshed" } else { "failed" },
        "message": result.as_ref().err().map(|error| types::safe_message(&error.message)),
        "expiresBefore": before.get(id).and_then(|item| item.expires_at),
        "expiresAfter": after.get(id).and_then(|item| item.expires_at),
        "credentialChanged": result.is_ok(),
        "forced": true,
        "durationMs": started.elapsed().as_millis().min(i64::MAX as u128) as i64,
    });
    let detail = recorder.finish(vec![types::item(&raw, 0, &before)], None);
    if let Err(error) = detail {
        return Err(GatewayError::with_status(500, error));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_refresh_allows_rechecking_relogin_flagged_refreshable_accounts() {
        let ag = json!({ "needsRelogin": true, "canRefresh": true, "canSyncCredentials": false });
        assert!(!blocks_manual_refresh_when_relogin_flagged("antigravity", &ag));
        assert!(!blocks_manual_refresh_when_relogin_flagged("workbuddy", &ag));

        let no_refresh = json!({ "needsRelogin": true, "canRefresh": false, "canSyncCredentials": false });
        assert!(blocks_manual_refresh_when_relogin_flagged("antigravity", &no_refresh));

        assert!(blocks_manual_refresh_when_relogin_flagged("codearts", &ag));
        assert!(blocks_manual_refresh_when_relogin_flagged("codex-subscription", &ag));
        assert!(blocks_manual_refresh_when_relogin_flagged("chatgpt-subscription", &ag));

        let desktop_sync = json!({ "needsRelogin": true, "canRefresh": false, "canSyncCredentials": true });
        assert!(!blocks_manual_refresh_when_relogin_flagged("codearts", &desktop_sync));
    }

    fn make_item(
        provider: &str,
        provider_label: &str,
        account_id: Option<&str>,
        account_name: Option<&str>,
        status: &str,
        message: Option<&str>,
    ) -> Item {
        Item {
            id: "0".to_string(),
            provider: provider.to_string(),
            provider_label: provider_label.to_string(),
            account_id: account_id.map(str::to_string),
            account_name: account_name.map(str::to_string),
            status: status.to_string(),
            message: message.map(str::to_string),
            count: None,
            refreshed_at: None,
            expires_before: None,
            expires_after: None,
            credential_changed: None,
            duration_ms: None,
            fixed: None,
            retry_at: None,
            forced: false,
            current_version: None,
            latest_version: None,
            change_label: None,
            warmup_group: None,
            warmup_model: None,
            warmup_prompt: None,
        }
    }

    fn make_detail(task_id: &str, results: Vec<Item>) -> Detail {
        let (refreshed, skipped, failed) = types::summary(&results);
        Detail {
            run: types::Run {
                id: "run-1".to_string(),
                task_id: task_id.to_string(),
                source: "automatic".to_string(),
                retry_of: None,
                started_at: 0,
                finished_at: Some(10),
                duration_ms: Some(10),
                status: types::status(refreshed, failed, None).to_string(),
                refreshed,
                skipped,
                failed,
                total: results.len(),
                error: None,
                metadata: None,
            },
            results,
        }
    }

    #[test]
    fn summary_omits_failure_details_when_none_failed() {
        let detail = make_detail(
            MODEL,
            vec![
                make_item("openai", "OpenAI", None, None, "refreshed", None),
                make_item("claude", "Claude", None, None, "skipped", Some("沿用缓存")),
            ],
        );
        assert_eq!(summary(&detail), "成功 1 家提供商，跳过 1，失败 0");
    }

    #[test]
    fn summary_lists_up_to_three_failures_and_total_count() {
        let detail = make_detail(
            MODEL,
            vec![
                make_item("p1", "OpenAI", None, None, "refreshed", None),
                make_item("p2", "", None, None, "failed", Some("HTTP 502")),
                make_item("p3", "Gemini", None, None, "failed", Some("   ")),
                make_item("p4", "Kiro", None, None, "failed", None),
                make_item("p5", "Qwen", None, None, "failed", Some("请求超时")),
            ],
        );
        assert_eq!(
            summary(&detail),
            "成功 1 家提供商，跳过 0，失败 4；失败详情：p2: HTTP 502；Gemini: 未知原因；Kiro: 未知原因 等共 4 项"
        );
    }

    #[test]
    fn summary_compacts_multiline_and_overlong_reasons() {
        let long_reason = format!("第一行报错\n   {}\n末尾", "上游网关返回异常状态码；".repeat(12));
        let detail = make_detail(
            MODEL,
            vec![
                make_item("p1", "ProviderA", None, None, "failed", Some(&long_reason)),
                make_item(
                    "p2",
                    "ProviderB",
                    None,
                    None,
                    "failed",
                    Some("Bearer secret-token-value\n连接重置"),
                ),
            ],
        );
        let text = summary(&detail);
        assert!(!text.contains('\n'));
        assert!(!text.contains("secret-token-value"));
        assert!(!text.contains("末尾"));
        assert!(text.contains("ProviderA: 第一行报错 上游网关返回异常状态码"));
        assert!(text.contains("…；ProviderB: [已隐藏凭证] 连接重置"));
    }

    #[test]
    fn summary_compacts_models_dev_metadata_failure() {
        let mut detail = make_detail(MODEL, Vec::new());
        detail.run.metadata = Some(make_item(
            "models.dev",
            "models.dev",
            None,
            None,
            "failed",
            Some(&format!("第一行\n{}", "元数据同步超时 ".repeat(20))),
        ));
        let text = summary(&detail);
        assert!(!text.contains('\n'));
        assert!(text.starts_with("成功 0 家提供商，跳过 0，失败 0；models.dev 更新失败：第一行 "));
        assert!(text.ends_with('…'));
    }

    #[test]
    fn summary_includes_account_for_credential_failures() {
        let detail = make_detail(
            CREDENTIAL,
            vec![
                make_item(
                    "antigravity",
                    "Antigravity",
                    Some("acc-1"),
                    Some("主号"),
                    "failed",
                    Some("refresh_token 已失效"),
                ),
                make_item(
                    "antigravity",
                    "Antigravity",
                    Some("acc-2"),
                    None,
                    "failed",
                    Some("网络超时"),
                ),
            ],
        );
        assert_eq!(
            summary(&detail),
            "成功 0 个账号，跳过 0，失败 2；失败详情：Antigravity（主号）: refresh_token 已失效；Antigravity（acc-2）: 网络超时"
        );
    }
}
