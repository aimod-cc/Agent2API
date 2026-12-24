use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::key_scope::KeyScope;
use crate::server::core::maintenance::storage::Recorder;
use crate::server::core::maintenance::types::{self as maint_types, Detail, Item};
use crate::server::core::upstream::aggregate::aggregate_frame_stream;
use crate::server::core::upstream::sse::FramePolicy;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest, UpstreamService};
use crate::server::core::{providers, routing, usage_query, usage_records};
use crate::server::logging;

use super::config::{
    self, WarmupConfig, WarmupScheduleMode, WarmupWindowTarget,
};
use super::targets::{
    self, inspect_group_fullness, list_provider_options, WindowFullness, DEFAULT_GROUP_ID,
    DEFAULT_GROUP_NAME,
};

const WARMUP_TIMEOUT: Duration = Duration::from_secs(45);
const POST_WARMUP_REFRESH_DELAY: Duration = Duration::from_secs(2);
const POST_WARMUP_ANCHOR_RECHECK_DELAY: Duration = Duration::from_secs(6);
const POST_WARMUP_REFRESH_TIMEOUT: Duration = Duration::from_secs(20);
const STAGGER_DELAY: Duration = Duration::from_millis(1200);
const TICK_INTERVAL: Duration = Duration::from_secs(15);
const ON_RESET_SCAN_MS: i64 = 5 * 60_000;

static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

struct RunningGuard;

impl RunningGuard {
    fn try_acquire() -> Option<Self> {
        RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualWarmupRequest {
    #[serde(default)]
    pub account_ids: Vec<String>,
    /// provider_id -> (group_id -> model_id)；缺省按自动推荐模型补齐
    #[serde(default)]
    pub targets: HashMap<String, HashMap<String, String>>,
    /// 通用配额组 ID 过滤（空 = 该账号所属提供商全部已识别配额组）
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub only_full_window: bool,
    #[serde(default)]
    pub window_target: Option<WarmupWindowTarget>,
    #[serde(default)]
    pub prompt: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug)]
pub struct WarmupStep {
    pub provider: String,
    pub account_id: String,
    pub group_id: String,
    pub group_name: String,
    pub model: String,
    pub prompt: String,
    pub only_full_window: bool,
    pub window_target: WarmupWindowTarget,
    pub check_cooldown_hours: Option<u32>,
    /// 定时任务与全量「立即预热」时跳过已知需验证/无资格/需重登的账号；单账号手测或点「重试」仍实时探测。
    pub skip_known_unusable: bool,
}

fn build_steps_from_config(store: &AccountStore, cfg: &WarmupConfig, enforce_cooldown: bool) -> Vec<WarmupStep> {
    let options = list_provider_options(store);
    let option_map: HashMap<String, targets::WarmupProviderOption> =
        options.into_iter().map(|opt| (opt.id.clone(), opt)).collect();
    let prompt = config::normalize_prompt(&cfg.prompt);
    let only_full = if cfg.schedule_mode == WarmupScheduleMode::OnReset {
        true
    } else {
        cfg.only_full_window
    };
    let cooldown = (enforce_cooldown && cfg.schedule_mode == WarmupScheduleMode::OnReset)
        .then_some(cfg.cooldown_hours);

    let mut steps = Vec::new();
    for (provider, rule) in &cfg.providers {
        if !rule.enabled || rule.targets.is_empty() {
            continue;
        }
        let Some(opt) = option_map.get(provider) else {
            continue;
        };
        let selected_set: HashSet<&str> = rule.account_ids.iter().map(String::as_str).collect();
        let accounts: Vec<&targets::WarmupAccountOption> = opt
            .accounts
            .iter()
            .filter(|acc| {
                acc.enabled
                    && (rule.account_scope != "selected" || selected_set.contains(acc.id.as_str()))
            })
            .collect();

        for acc in accounts {
            for (group_id, model) in &rule.targets {
                let group_name = opt
                    .groups
                    .iter()
                    .find(|g| g.id.eq_ignore_ascii_case(group_id))
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| {
                        if group_id == DEFAULT_GROUP_ID {
                            DEFAULT_GROUP_NAME.to_string()
                        } else {
                            group_id.clone()
                        }
                    });
                steps.push(WarmupStep {
                    provider: provider.clone(),
                    account_id: acc.id.clone(),
                    group_id: group_id.clone(),
                    group_name,
                    model: model.clone(),
                    prompt: prompt.clone(),
                    only_full_window: only_full,
                    window_target: cfg.window_target.clone(),
                    check_cooldown_hours: cooldown,
                    skip_known_unusable: true,
                });
            }
        }
    }
    steps
}

fn build_steps_for_manual(store: &AccountStore, req: &ManualWarmupRequest) -> Result<Vec<WarmupStep>, String> {
    if req.account_ids.is_empty() {
        return Err("请至少选择一个要预热的账号".to_string());
    }
    let saved_cfg = config::load_config();
    let prompt = config::normalize_prompt(req.prompt.as_deref().unwrap_or(&saved_cfg.prompt));
    let window_target = req
        .window_target
        .clone()
        .unwrap_or_else(|| saved_cfg.window_target.clone());
    let options = list_provider_options(store);
    let option_map: HashMap<String, targets::WarmupProviderOption> =
        options.into_iter().map(|opt| (opt.id.clone(), opt)).collect();

    let mut seen_ids = HashSet::new();
    let mut steps = Vec::new();
    for raw_id in &req.account_ids {
        let id = raw_id.trim();
        if id.is_empty() || !seen_ids.insert(id.to_string()) {
            continue;
        }
        let Some(account) = store.public_account_by_id(id) else {
            continue;
        };
        let provider = routing::provider_of(&account).to_string();
        let Some(opt) = option_map.get(&provider) else {
            continue;
        };
        let explicit_targets = req.targets.get(&provider);
        let chosen_groups: Vec<&targets::WarmupGroupOption> = if let Some(map) = explicit_targets {
            opt.groups
                .iter()
                .filter(|g| map.keys().any(|k| k.eq_ignore_ascii_case(&g.id)))
                .collect()
        } else if !req.group_ids.is_empty() {
            opt.groups
                .iter()
                .filter(|g| req.group_ids.iter().any(|id| id.eq_ignore_ascii_case(&g.id)))
                .collect()
        } else {
            opt.groups.iter().collect()
        };

        for group in chosen_groups {
            let model = explicit_targets
                .and_then(|map| {
                    map.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&group.id))
                        .map(|(_, v)| v.clone())
                })
                .filter(|m| !m.trim().is_empty())
                .or_else(|| {
                    saved_cfg
                        .providers
                        .get(&provider)
                        .and_then(|r| {
                            r.targets
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case(&group.id))
                                .map(|(_, v)| v.clone())
                        })
                })
                .unwrap_or_else(|| group.default_model.clone());
            steps.push(WarmupStep {
                provider: provider.clone(),
                account_id: id.to_string(),
                group_id: group.id.clone(),
                group_name: group.name.clone(),
                model,
                prompt: prompt.clone(),
                only_full_window: req.only_full_window,
                window_target: window_target.clone(),
                check_cooldown_hours: None,
                skip_known_unusable: false,
            });
        }
    }

    if steps.is_empty() {
        return Err("所选账号没有可预热的配额分组或可用模型".to_string());
    }
    Ok(steps)
}

pub fn launch_scheduled_or_full(
    store: AccountStore,
    upstream: UpstreamService,
    manual: bool,
) -> Result<Detail, String> {
    let cfg = config::load_config();
    let steps = build_steps_from_config(&store, &cfg, !manual);
    if steps.is_empty() {
        return Err(if manual {
            "请先在「预热配置」中启用至少一个提供商并勾选配额分组".to_string()
        } else {
            "未配置可执行的预热范围".to_string()
        });
    }
    launch_steps(store, upstream, steps, if manual { "manual" } else { "automatic" }, None)
}

pub fn launch_manual(
    store: AccountStore,
    upstream: UpstreamService,
    req: ManualWarmupRequest,
) -> Result<Detail, String> {
    let steps = build_steps_for_manual(&store, &req)?;
    launch_steps(store, upstream, steps, "manual", None)
}

pub fn launch_retry(
    store: AccountStore,
    upstream: UpstreamService,
    previous: &Detail,
    item_id: Option<&str>,
) -> Result<Detail, String> {
    let saved_cfg = config::load_config();
    let mut steps = Vec::new();
    for item in &previous.results {
        if item.status != "failed" || item_id.is_some_and(|id| item.id != id) {
            continue;
        }
        let Some(account_id) = item.account_id.clone() else { continue };
        let group_id = item
            .warmup_group
            .clone()
            .unwrap_or_else(|| DEFAULT_GROUP_ID.to_string());
        let model = item.warmup_model.clone().unwrap_or_default();
        let prompt = config::normalize_prompt(
            item.warmup_prompt.as_deref().unwrap_or(&saved_cfg.prompt),
        );
        steps.push(WarmupStep {
            provider: item.provider.clone(),
            account_id,
            group_name: if group_id == DEFAULT_GROUP_ID {
                DEFAULT_GROUP_NAME.to_string()
            } else {
                group_id.clone()
            },
            group_id,
            model,
            prompt,
            only_full_window: false,
            window_target: saved_cfg.window_target.clone(),
            check_cooldown_hours: None,
            skip_known_unusable: false,
        });
    }
    if steps.is_empty() {
        return Err("没有可重试的失败项".to_string());
    }
    launch_steps(store, upstream, steps, "manual", Some(previous.run.id.clone()))
}

fn launch_steps(
    store: AccountStore,
    upstream: UpstreamService,
    steps: Vec<WarmupStep>,
    source: &'static str,
    retry_of: Option<String>,
) -> Result<Detail, String> {
    let Some(guard) = RunningGuard::try_acquire() else {
        return Err("账号预热正在执行中，请稍候".to_string());
    };
    let recorder = match Recorder::start(super::TASK_ID, source, retry_of.as_deref()) {
        Ok(rec) => rec,
        Err(error) => {
            drop(guard);
            return Err(error);
        }
    };
    let started = Detail {
        run: recorder.run.clone(),
        results: Vec::new(),
    };
    crate::spawn_task(async move {
        let _guard = guard;
        let _ = crate::server::core::runtime_capacity::background_scope(execute_steps(
            store, upstream, steps, source, recorder,
        ))
        .await;
    });
    Ok(started)
}

async fn execute_steps(
    store: AccountStore,
    upstream: UpstreamService,
    steps: Vec<WarmupStep>,
    source: &'static str,
    recorder: Recorder,
) -> Result<Detail, String> {
    let snapshots = maint_types::accounts(&store);
    let mut items: Vec<Item> = Vec::with_capacity(steps.len());
    let mut prev_account_id: Option<String> = None;

    for (index, step) in steps.iter().enumerate() {
        let step_started = Instant::now();
        let Some(account) = store.public_account_by_id(&step.account_id) else {
            items.push(make_item(
                step,
                index,
                &snapshots,
                "skipped",
                "已跳过",
                "账号已不存在，未执行预热".to_string(),
                step_started.elapsed(),
            ));
            continue;
        };
        if account.get("enabled").and_then(Value::as_bool) == Some(false) {
            items.push(make_item(
                step,
                index,
                &snapshots,
                "skipped",
                "已跳过",
                "账号已禁用，自动跳过".to_string(),
                step_started.elapsed(),
            ));
            continue;
        }
        if step.model.trim().is_empty() {
            items.push(make_item(
                step,
                index,
                &snapshots,
                "failed",
                "预热失败",
                format!("{} 没有可用的对话模型，请先刷新模型目录或在预热配置中指定模型", providers::label_of(&step.provider)),
                step_started.elapsed(),
            ));
            continue;
        }

        let rec = usage_records::load(&step.account_id);

        if let Some(reason) = account_missing_group_reason(&rec, &step.group_id, &step.group_name) {
            items.push(make_item(
                step,
                index,
                &snapshots,
                "skipped",
                "已跳过",
                reason,
                step_started.elapsed(),
            ));
            continue;
        }

        if step.skip_known_unusable {
            if let Some(reason) = account_unusable_reason(&account, &rec) {
                items.push(make_item(
                    step,
                    index,
                    &snapshots,
                    "skipped",
                    "已跳过",
                    reason,
                    step_started.elapsed(),
                ));
                continue;
            }
        }

        // 冷却判定（仅满额自动模式）
        if let Some(cooldown_hours) = step.check_cooldown_hours {
            let key = format!("{}:{}", step.account_id, step.group_id);
            let now = logging::now_ms();
            let state = config::load_state();
            if let Some(&last_ts) = state.cooldowns.get(&key) {
                let cooldown_ms = i64::from(cooldown_hours.max(1)) * 3_600_000;
                if now.saturating_sub(last_ts) < cooldown_ms {
                    items.push(make_item(
                        step,
                        index,
                        &snapshots,
                        "skipped",
                        "冷却中",
                        format!("{} 仍在 {} 小时冷却期内，自动跳过", step.group_name, cooldown_hours),
                        step_started.elapsed(),
                    ));
                    continue;
                }
            }
        }

        // 仅预热满额（100%）未计时窗口判定
        if step.only_full_window {
            let fullness = inspect_group_fullness(rec.usage.as_ref(), rec.last_success_at, &step.group_id, &step.window_target);
            if fullness == WindowFullness::AlreadyActive {
                items.push(make_item(
                    step,
                    index,
                    &snapshots,
                    "skipped",
                    "已跳过",
                    format!(
                        "{} 的{}已在倒计时中，自动跳过",
                        step.group_name,
                        step.window_target.label()
                    ),
                    step_started.elapsed(),
                ));
                continue;
            }
        }

        // 多账号之间温和错峰，避免瞬时并发打上游
        if prev_account_id
            .as_deref()
            .is_some_and(|prev| prev != step.account_id)
        {
            tokio::time::sleep(STAGGER_DELAY).await;
        }
        prev_account_id = Some(step.account_id.clone());

        match send_single_warmup(&upstream, step).await {
            Ok(()) => {
                let now = logging::now_ms();
                let key = format!("{}:{}", step.account_id, step.group_id);
                config::update_state(|state| {
                    state.cooldowns.insert(key, now);
                });
                let base_msg = format!("{} · {} · 提示词「{}」", step.group_name, step.model, step.prompt);
                let (change_label, message) = if usage_query::supports_usage(&account) {
                    tokio::time::sleep(POST_WARMUP_REFRESH_DELAY).await;
                    let first_reply = tokio::time::timeout(
                        POST_WARMUP_REFRESH_TIMEOUT,
                        usage_query::refresh_account_now(&store, &step.account_id),
                    )
                    .await;
                    let first_ok = refresh_reply_succeeded(&first_reply);
                    let first_after = usage_records::load(&step.account_id);
                    let mut outcome = verify_warmup_activation(
                        first_ok,
                        &rec,
                        &first_after,
                        &step.group_id,
                        &step.window_target,
                    );
                    // 刚被本次预热激活的满额窗口通常 used_percent 仍为 0，且 resetsAt 与预热前旧滑动时间不同，
                    // 单次 2s 刷新无法完成锚定比对；再等待 ≥5s（ANCHOR_MIN_ELAPSED_MS）做一次对照刷新。
                    if outcome == WarmupVerification::NotYetActivated && first_ok {
                        tokio::time::sleep(POST_WARMUP_ANCHOR_RECHECK_DELAY).await;
                        let second_reply = tokio::time::timeout(
                            POST_WARMUP_REFRESH_TIMEOUT,
                            usage_query::refresh_account_now(&store, &step.account_id),
                        )
                        .await;
                        let second_ok = refresh_reply_succeeded(&second_reply);
                        let second_after = usage_records::load(&step.account_id);
                        let second_outcome = verify_warmup_activation(
                            second_ok,
                            &first_after,
                            &second_after,
                            &step.group_id,
                            &step.window_target,
                        );
                        if second_outcome != WarmupVerification::Unverified {
                            outcome = second_outcome;
                        }
                    }
                    match outcome {
                        WarmupVerification::Activated => ("已启动倒计时", base_msg),
                        WarmupVerification::NotYetActivated => (
                            "请求成功，暂未见倒计时",
                            format!(
                                "{base_msg}（已刷新额度，{}仍满额且未进入倒计时）",
                                step.window_target.label()
                            ),
                        ),
                        WarmupVerification::Unverified => (
                            "预热请求成功",
                            format!("{base_msg}（未能核验最新额度状态）"),
                        ),
                    }
                } else {
                    ("预热请求成功", base_msg)
                };
                items.push(make_item(
                    step,
                    index,
                    &snapshots,
                    "refreshed",
                    change_label,
                    message,
                    step_started.elapsed(),
                ));
            }
            Err(error) => {
                items.push(make_item(
                    step,
                    index,
                    &snapshots,
                    "failed",
                    "预热失败",
                    error,
                    step_started.elapsed(),
                ));
            }
        }
    }

    let (refreshed, skipped, failed) = maint_types::summary(&items);
    let detail = recorder.finish(items, None);
    let summary_text = format!("成功 {refreshed} 项，跳过 {skipped}，失败 {failed}");
    let now = logging::now_ms();
    let cfg = config::load_config();
    config::update_state(|state| {
        state.last_run_at = now;
        if source == "automatic" {
            state.last_auto_run_at = now;
            state.next_run_at = config::compute_next_run_at(&cfg, now, now).unwrap_or(0);
        }
        state.last_result = Some(summary_text.clone());
        state.last_error = if failed > 0 {
            Some(format!("有 {failed} 项预热失败"))
        } else {
            None
        };
    });
    logging::log_with_level(
        "[Warmup]",
        &format!("账号预热（{}）：{summary_text}", if source == "manual" { "手动" } else { "定时" }),
        if failed > 0 { "error" } else { "info" },
    );
    detail
}

async fn send_single_warmup(upstream: &UpstreamService, step: &WarmupStep) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + WARMUP_TIMEOUT;
    let telemetry = Arc::new(RequestTelemetry::new());
    let body = json!({
        "model": step.model,
        "messages": [
            { "role": "user", "content": step.prompt }
        ],
        "max_tokens": 16,
        "stream": false,
    });
    let request = ForwardRequest {
        body,
        stream: false,
        dedupe_key: String::new(),
        client_headers: Default::default(),
        telemetry: telemetry.clone(),
        allowed_providers: Some(KeyScope::provider_only(&step.provider)),
        pinned_account: Some(step.account_id.clone()),
        ignore_model_gate: true,
        proxy_override: None,
    };

    match tokio::time::timeout_at(deadline, upstream.forward(request)).await {
        Err(_) => Err(format!("预热请求超时（{} 秒内未返回响应）", WARMUP_TIMEOUT.as_secs())),
        Ok(Err(error)) => Err(maint_types::safe_message(&error.message)),
        Ok(Ok(ForwardOutcome::Completion { .. })) | Ok(Ok(ForwardOutcome::Native(_))) => Ok(()),
        Ok(Ok(ForwardOutcome::Stream { stream, .. })) => {
            match tokio::time::timeout_at(
                deadline,
                aggregate_frame_stream(stream.boxed(), telemetry, FramePolicy::default()),
            )
            .await
            {
                Err(_) => Err(format!("预热流式响应超时（{} 秒）", WARMUP_TIMEOUT.as_secs())),
                Ok(Err(error)) => Err(maint_types::safe_message(&error.message)),
                Ok(Ok(_)) => Ok(()),
            }
        }
    }
}

fn make_item(
    step: &WarmupStep,
    index: usize,
    snapshots: &HashMap<String, maint_types::AccountSnapshot>,
    status: &str,
    change_label: &str,
    message: String,
    elapsed: Duration,
) -> Item {
    let raw = json!({
        "provider": step.provider,
        "providerLabel": providers::label_of(&step.provider),
        "accountId": step.account_id,
        "status": status,
        "changeLabel": change_label,
        "message": message,
        "durationMs": elapsed.as_millis().min(i64::MAX as u128) as i64,
        "warmupGroup": step.group_id,
        "warmupModel": step.model,
        "warmupPrompt": step.prompt,
    });
    maint_types::item(&raw, index, snapshots)
}

/// 后台定时预热调度循环（由 ServerState::bootstrap 启动一次）。
pub fn spawn(store: AccountStore, upstream: UpstreamService) {
    crate::spawn_task(async move {
        // 启动后短暂等待插件加载完成，避免首秒误判提供商未就绪
        tokio::time::sleep(Duration::from_secs(12)).await;
        loop {
            let cfg = config::load_config();
            if cfg.enabled && !is_running() {
                let now = logging::now_ms();
                let state = config::load_state();
                match cfg.schedule_mode {
                    WarmupScheduleMode::OnReset => {
                        if now.saturating_sub(state.last_scan_at) >= ON_RESET_SCAN_MS {
                            config::update_state(|s| s.last_scan_at = now);
                            if has_any_ready_on_reset(&store, &cfg, &state, now) {
                                let _ = launch_scheduled_or_full(store.clone(), upstream.clone(), false);
                            }
                        }
                    }
                    WarmupScheduleMode::Weekly
                    | WarmupScheduleMode::Daily
                    | WarmupScheduleMode::Hourly => {
                        let due_at = if state.next_run_at > 0 {
                            state.next_run_at
                        } else {
                            let computed = config::compute_next_run_at(&cfg, state.last_auto_run_at, now)
                                .unwrap_or(0);
                            if computed > 0 {
                                config::update_state(|s| s.next_run_at = computed);
                            }
                            computed
                        };
                        if due_at > 0 && now >= due_at {
                            let _ = launch_scheduled_or_full(store.clone(), upstream.clone(), false);
                        }
                    }
                }
            }
            tokio::time::sleep(TICK_INTERVAL).await;
        }
    });
}

fn account_missing_group_reason(
    rec: &usage_records::UsageRecord,
    group_id: &str,
    group_name: &str,
) -> Option<String> {
    if rec.error.is_some() || group_id.trim().is_empty() || group_id == DEFAULT_GROUP_ID {
        return None;
    }
    let usage = rec.usage.as_ref()?.as_object()?;
    let windows = usage.get("windows").and_then(Value::as_array)?;
    let mut named_groups = 0usize;
    let mut matched = false;
    for row in windows {
        let Some(obj) = row.as_object() else { continue };
        if obj.get("aside").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let group = obj.get("group").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if group.is_empty() {
            return None;
        }
        named_groups += 1;
        if group.eq_ignore_ascii_case(group_id) {
            matched = true;
        }
    }
    if named_groups == 0 {
        return None;
    }
    if !matched {
        if let Some(quotas) = usage.get("modelQuotas").and_then(Value::as_array) {
            matched = quotas.iter().any(|row| {
                row.get("group")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|group| group.eq_ignore_ascii_case(group_id))
            });
        }
    }
    (!matched).then(|| format!("该账号当前套餐不含「{group_name}」配额分组，自动跳过"))
}

fn account_unusable_reason(account: &Value, rec: &usage_records::UsageRecord) -> Option<String> {
    if account.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        let reason = account
            .get("needsReloginReason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("凭证已失效或需重新授权");
        return Some(format!("账号需要重新登录（{reason}），自动跳过"));
    }
    let err_msg = rec
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let code = rec.code.as_deref();
    let label = if usage_query::is_verification_required(code) {
        "账号待完成官方验证，自动跳过"
    } else if code == Some("antigravity_eligibility") {
        "账号不符合官方使用资格，自动跳过"
    } else if code == Some("antigravity_service_restricted") {
        "账号已被官方限制服务，自动跳过"
    } else if crate::server::core::credential_maintenance::is_refresh_unconfirmed_code(code)
        || matches!(
            code,
            Some(
                "antigravity_scope_relogin"
                    | "refresh_token_expired"
                    | "credential_refresh_unavailable"
                    | "account_origin_authorization_required"
            )
        )
    {
        "账号凭证或授权异常，自动跳过"
    } else {
        return None;
    };
    Some(format!("{label}：{}", maint_types::safe_message(err_msg)))
}

fn has_any_ready_on_reset(
    store: &AccountStore,
    cfg: &WarmupConfig,
    state: &config::WarmupState,
    now: i64,
) -> bool {
    let steps = build_steps_from_config(store, cfg, true);
    let cooldown_ms = i64::from(cfg.cooldown_hours.max(1)) * 3_600_000;
    for step in steps {
        let key = format!("{}:{}", step.account_id, step.group_id);
        if state
            .cooldowns
            .get(&key)
            .is_some_and(|last| now.saturating_sub(*last) < cooldown_ms)
        {
            continue;
        }
        let rec = usage_records::load(&step.account_id);
        if account_missing_group_reason(&rec, &step.group_id, &step.group_name).is_some() {
            continue;
        }
        if store
            .public_account_by_id(&step.account_id)
            .is_some_and(|account| account_unusable_reason(&account, &rec).is_some())
        {
            continue;
        }
        if inspect_group_fullness(rec.usage.as_ref(), rec.last_success_at, &step.group_id, &cfg.window_target)
            == WindowFullness::FullUnstarted
        {
            return true;
        }
    }
    false
}


fn refresh_reply_succeeded(
    reply: &Result<Result<Value, usage_query::TargetError>, tokio::time::error::Elapsed>,
) -> bool {
    matches!(
        reply,
        Ok(Ok(value)) if value.get("queryStatus").and_then(Value::as_str) == Some("success")
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WarmupVerification {
    Activated,
    NotYetActivated,
    Unverified,
}

fn verify_warmup_activation(
    refreshed_ok: bool,
    before: &usage_records::UsageRecord,
    after: &usage_records::UsageRecord,
    group_id: &str,
    target: &WarmupWindowTarget,
) -> WarmupVerification {
    if !refreshed_ok || after.error.is_some() || after.last_success_at <= 0 {
        return WarmupVerification::Unverified;
    }
    if before.last_success_at > 0 && after.last_success_at <= before.last_success_at {
        return WarmupVerification::Unverified;
    }
    match inspect_group_fullness(after.usage.as_ref(), after.last_success_at, group_id, target) {
        WindowFullness::AlreadyActive => WarmupVerification::Activated,
        WindowFullness::FullUnstarted => WarmupVerification::NotYetActivated,
        WindowFullness::Unknown => WarmupVerification::Unverified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_usage_record() -> usage_records::UsageRecord {
        usage_records::UsageRecord {
            usage: None,
            error: None,
            diagnostics: None,
            code: None,
            remaining: None,
            unlimited: false,
            last_success_at: 0,
            last_attempt_at: 0,
            query_config: String::new(),
            query_request_id: String::new(),
        }
    }

    #[test]
    fn skips_missing_group_only_for_valid_named_group_reports() {
        let mut free_rec = empty_usage_record();
        free_rec.usage = Some(json!({
            "windows": [
                { "group": "Gemini", "window": "weekly", "remainingPercent": 100.0 }
            ]
        }));
        assert!(account_missing_group_reason(&free_rec, "Claude/GPT", "Claude/GPT").is_some());
        assert!(account_missing_group_reason(&free_rec, "Gemini", "Gemini").is_none());
        assert!(account_missing_group_reason(&free_rec, DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME).is_none());

        // 最近一次查询失败时保留旧快照也不草率跳过缺组
        let mut stale_rec = free_rec.clone();
        stale_rec.error = Some("临时网络错误".into());
        assert!(account_missing_group_reason(&stale_rec, "Claude/GPT", "Claude/GPT").is_none());
    }

    #[test]
    fn identifies_unusable_accounts_from_usage_or_relogin_state() {
        let normal = json!({ "id": "acc-1", "enabled": true });
        let mut verify_rec = empty_usage_record();
        verify_rec.error = Some("Antigravity 要求完成官方账号验证，请在官方页面处理后重试".into());
        verify_rec.code = Some("usage_verification_required".into());
        assert!(account_unusable_reason(&normal, &verify_rec)
            .is_some_and(|msg| msg.contains("官方验证")));

        let mut elig_rec = empty_usage_record();
        elig_rec.error = Some("官方报告该账号不符合 Antigravity 使用资格".into());
        elig_rec.code = Some("antigravity_eligibility".into());
        assert!(account_unusable_reason(&normal, &elig_rec)
            .is_some_and(|msg| msg.contains("使用资格")));

        let relogin_acc = json!({ "id": "acc-2", "needsRelogin": true, "needsReloginReason": "授权已撤销" });
        assert!(account_unusable_reason(&relogin_acc, &empty_usage_record())
            .is_some_and(|msg| msg.contains("重新登录")));
    }

    #[test]
    fn distinguishes_verified_countdown_from_unstarted_full_window() {
        let now = 1_800_000_000_000_i64;
        let before = empty_usage_record();

        // 1. 刷新后仍满额且重置时间贴近整周（滑动未启动）-> NotYetActivated
        let mut still_sliding = empty_usage_record();
        still_sliding.last_success_at = now;
        still_sliding.usage = Some(json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 604_795_000 }
            ]
        }));
        assert_eq!(
            verify_warmup_activation(true, &before, &still_sliding, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WarmupVerification::NotYetActivated
        );

        // 2. 刷新后虽仍为 100%，但后端已标记 countdownActive: true -> Activated
        let mut active_at_full = empty_usage_record();
        active_at_full.last_success_at = now;
        active_at_full.usage = Some(json!({
            "windows": [
                { "key": "secondary", "window": "weekly", "remainingPercent": 100.0, "windowSeconds": 604800.0, "resetsAt": now + 604_795_000, "countdownActive": true }
            ]
        }));
        assert_eq!(
            verify_warmup_activation(true, &before, &active_at_full, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WarmupVerification::Activated
        );

        // 3. 刷新失败 -> Unverified
        assert_eq!(
            verify_warmup_activation(false, &before, &active_at_full, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WarmupVerification::Unverified
        );

        // 4. 被并发刷新取消/顶替，queryStatus != success 或 last_success_at 未推进 -> Unverified
        assert!(!refresh_reply_succeeded(&Ok(Ok(json!({ "queryStatus": "superseded" })))));
        assert!(refresh_reply_succeeded(&Ok(Ok(json!({ "queryStatus": "success" })))));
        let mut same_ts_before = empty_usage_record();
        same_ts_before.last_success_at = now;
        assert_eq!(
            verify_warmup_activation(true, &same_ts_before, &still_sliding, DEFAULT_GROUP_ID, &WarmupWindowTarget::Weekly),
            WarmupVerification::Unverified
        );
    }
}
