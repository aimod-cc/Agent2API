//! WorkBuddy 国际版日活保活的**模型链配置**。
//!
//! ── 为什么它是一份独立配置 ──────────────────────────────────
//! 保活走免费模型链，而免费模型是上游运营态的事实：模型下线、改名、新增，都可能
//! 让那条链整条失效 —— 保活失败一天，国际版的活跃奖励就断一天。所以链路开放给
//! 用户自定义：签到中心「自动签到」卡里直接编辑，落 config.json 的
//! `checkinKeepalive.models`。
//!
//! ── 缺省链在插件里（2026-10 插件化）─────────────────────────
//! 「上游此刻有哪些免费模型」是上游知识，随实现搬到提供商插件了。因此这里
//! 的缺省值是**空**：用户没配时网关不下发 `models`，由插件用它自己的缺省链 ——
//! 网关不再持有那份会过时的名单。用户配了就用用户的（那是纯配置）。
//!
//! ── 读口径 ─────────────────────────────────────────────────
//! 两种落盘形态都认：对象 `{"models": […]}`（写入侧落的就是这一种）与裸数组
//! `[…]`（旧形态 / 手改配置）。缺失 / 非上述形态 / 全是空串都回落缺省链 ——
//! 与 `auto_checkin::normalize_providers` 同一条兜底哲学：旧 config.json 里没有
//! 这个字段，读出来必须是合法默认行为。归一化逐项 trim、丢空串、去重（保序）：
//! 用户在输入框里写的多半是「逗号/空格分隔的一行」，api 层拆好数组再进来，
//! 这里做最后一道净化。

use serde_json::{Value, json};

use crate::server::config;
use crate::server::core::account_store::AccountStore;
use crate::server::logging;

/// config.json 里承载保活模型链的键
const CONFIG_KEY: &str = "checkinKeepalive";

/// 缺省模型链：**空** —— 由插件用自己的那份（见模块头）。
///
/// 保留这个函数是为了让 `models()` 的「回落缺省」分支有具名出口：网关手里
/// 没有「哪些模型免费」的事实，空数组就是它该说的话。
pub fn default_models() -> Vec<String> {
    Vec::new()
}

/// 归一化一份模型清单：逐项 trim、丢空串、去重（保序）。
fn normalize(list: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::with_capacity(list.len());
    for item in list {
        let model = item.trim();
        if model.is_empty() || seen.iter().any(|existing| existing == model) {
            continue;
        }
        seen.push(model.to_string());
    }
    seen
}

/// 当前生效的保活模型链（配置缺失 / 非法时回落缺省链）。
///
/// ── 两种落盘形态都认（修复 #183）────────────────────────────
/// 写入侧（[`set_models`]）落的是**对象** `{"models": […]}`，而这里早先只按
/// **数组**解析 —— 存进去的是对象、读回来按数组匹配，`Value::Array` 永远不命中，
/// 于是每次读都回落缺省链：界面表现为「保存成功、日志也打成功，但输入框和重启后
/// 都还是原链路」，落库实际上是对的。现在对象优先取 `models` 键，数组（旧形态 /
/// 手改配置）照收，两者之外一律回落缺省。
fn models_from_raw(raw: &serde_json::Map<String, Value>) -> Vec<String> {
    let Some(value) = raw.get(CONFIG_KEY) else {
        return default_models();
    };
    let items = match value {
        Value::Array(items) => items.as_slice(),
        Value::Object(_) => match value.get("models").and_then(Value::as_array) {
            Some(items) => items.as_slice(),
            None => return default_models(),
        },
        _ => return default_models(),
    };
    let picked = normalize(
        &items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>(),
    );
    if picked.is_empty() {
        default_models()
    } else {
        picked
    }
}

fn binding_id_from_raw(raw: &serde_json::Map<String, Value>) -> Option<String> {
    raw.get(CONFIG_KEY)
        .and_then(|value| value.get("apiKeyId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub fn models() -> Vec<String> {
    config::with_raw(models_from_raw).unwrap_or_else(default_models)
}

/// 保存保活模型链。**空清单 = 恢复缺省**：用户把输入框清空的意思是
/// 「我不确定该填什么」，替他回到出厂链比把保活关掉更接近本意
/// （保活链为空等于国际版日活永远只剩保活失败，那不该是一句配置就能造成的）。
/// 返回归一化后的清单（写盘失败返回 Err，调用方把原因吐给界面）。
///
/// ── API Key 的缺省：取第一把可用 Key ────────────────────────
/// 改造前不选 Key 就是 `None`，而 `authorized_models()` 对 `None` 直接报
/// 「请先选择 API Key」—— 用户必须在签到中心手动挑一次才能让保活跑起来，
/// 而界面上那句提示又只在保存后才出现。现在缺省落到 [`first_key_id`]：
/// 有可用 Key 就直接用它，用户之后想换再换。显式传 `null` 仍表示「不选」，
/// 那是用户清空下拉的动作，必须尊重。
pub fn set_models(list: &[String], api_key_id: Option<Option<String>>) -> Result<Vec<String>, String> {
    let selected = api_key_id.unwrap_or_else(|| binding_id().or_else(first_key_id));
    if let Some(id) = selected.as_deref() {
        access_for_id(id).map_err(|error| error.message)?;
    }
    let picked = normalize(list);
    let value: Vec<String> = if picked.is_empty() { default_models() } else { picked };
    config::try_update_raw_field(
        CONFIG_KEY,
        |current| {
            *current = json!({ "models": &value, "apiKeyId": &selected });
            Ok(())
        },
        || "保存保活模型链失败（配置数据库不可用）".to_string(),
    )?;
    let summary = if value.is_empty() {
        "（已清空）".to_string()
    } else {
        value.join(" → ")
    };
    logging::log(
        "[Checkin]",
        &format!("WorkBuddy 国际版保活模型链已改为 {summary}"),
    );
    Ok(value)
}

/// 第一把**可用**的网关 Key（缺省绑定用）。
///
/// 顺序与「网关 Key」页一致（`api_keys::list()` 的落盘顺序 = 创建顺序），
/// 跳过停用 / 解密失败的记录。环境变量 Key 排在最后：它没有记录、也没有
/// 白名单，用户建了真 Key 时优先用真的那把。
fn first_key_id() -> Option<String> {
    use crate::server::core::api_keys;
    if let Some(entry) = api_keys::first_usable() {
        return Some(entry.id);
    }
    crate::server::config::parse::env_api_key_value().map(|_| "env".to_string())
}

pub fn binding_id() -> Option<String> {
    config::with_raw(binding_id_from_raw).flatten()
}

/// 实际生效的 Key：显式绑定的那把；没绑过就是第一把可用 Key。
///
/// 读侧（`state` / `authorized_models`）一律走这里，写侧（`set_models`）在用户
/// 没指定时也落到它 —— 于是「界面显示哪把」与「保活实际用哪把」永远同一个答案。
pub fn effective_key_id() -> Option<String> {
    binding_id().or_else(first_key_id)
}

fn access_for_entry(entry: crate::server::core::api_keys::ApiKeyEntry) -> (crate::server::core::key_scope::KeyScope, crate::server::request_stats::ApiKeyIdentity) {
    use crate::server::core::key_scope::KeyScope;
    use crate::server::request_stats::ApiKeyIdentity;
    let scope = KeyScope::from_entry(&entry);
    let identity = ApiKeyIdentity {
        id: entry.id,
        name: entry.name,
        source: "key".to_string(),
    };
    (scope, identity)
}

fn access_for_id(id: &str) -> Result<(crate::server::core::key_scope::KeyScope, crate::server::request_stats::ApiKeyIdentity), crate::server::errors::GatewayError> {
    use crate::server::core::{api_keys, key_scope::KeyScope};
    use crate::server::errors::GatewayError;
    use crate::server::request_stats::ApiKeyIdentity;
    if id == "env" && config::parse::env_api_key_value().is_some() {
        return Ok((KeyScope::default(), ApiKeyIdentity { source: "env".to_string(), ..Default::default() }));
    }
    let entry = api_keys::usable_by_id(id)
        .ok_or_else(|| GatewayError::with_status(401, "保活 API Key 已停用、删除或不可用，请重新选择"))?;
    Ok(access_for_entry(entry))
}

fn validate_scope_for(
    provider: &str,
    models: &[String],
    scope: &crate::server::core::key_scope::KeyScope,
) -> Result<(), crate::server::errors::GatewayError> {
    use crate::server::errors::GatewayError;
    let label = crate::server::core::providers::label_of(provider);
    if !scope.allows_provider(provider) {
        return Err(GatewayError::with_status(403, format!("保活 API Key 不允许 {label}")));
    }
    if models.is_empty() {
        let message = if scope.restricts_models() {
            "受限 API Key 的保活模型链不能为空，请明确填写获准使用的模型".to_string()
        } else {
            format!("尚未配置保活模型链：{label}不设默认模型，请在签到中心「保活模型链」中添加至少一个可用对话模型")
        };
        return Err(GatewayError::with_status(403, message));
    }
    if models.iter().any(|model| !scope.allows_requested_model(model)) {
        return Err(GatewayError::with_status(403, "保活模型链包含所选 API Key 未授权的模型"));
    }
    Ok(())
}

fn validate_scope_targets(
    providers: &[String],
    models: &[String],
    scope: &crate::server::core::key_scope::KeyScope,
) -> Result<(), crate::server::errors::GatewayError> {
    if providers.is_empty() {
        return validate_scope_for(
            crate::server::core::providers::workbuddy::Region::Intl.provider_id(),
            models,
            scope,
        );
    }
    for provider in providers {
        validate_scope_for(provider, models, scope)?;
    }
    Ok(())
}

pub fn authorized_models_for(
    provider: &str,
) -> Result<(Vec<String>, crate::server::request_stats::ApiKeyIdentity), crate::server::errors::GatewayError> {
    use crate::server::errors::GatewayError;
    let (models, bound_id) = config::with_raw(|raw| (models_from_raw(raw), binding_id_from_raw(raw)))
        .unwrap_or_else(|| (default_models(), None));
    let id = bound_id.or_else(first_key_id).ok_or_else(|| GatewayError::with_status(401, "日活保活会调用模型，请先在「网关 Key」页创建一把 Key（或设置环境变量 Key）"))?;
    let (scope, identity) = access_for_id(&id)?;
    validate_scope_for(provider, &models, &scope)?;
    if let Some(key_id) = scope.key_id() {
        if scope.usage_limit().is_some() || scope.max_concurrent().is_some() {
            let _lease = crate::server::core::key_usage::check_and_reserve(
                key_id,
                scope.key_name().unwrap_or(""),
                scope.usage_limit(),
                scope.max_concurrent(),
            )?;
        }
    }
    Ok((models, identity))
}

static REQUEST_STATS: std::sync::OnceLock<std::sync::Arc<crate::server::request_stats::RequestStats>> = std::sync::OnceLock::new();

pub fn install_stats(stats: std::sync::Arc<crate::server::request_stats::RequestStats>) {
    let _ = REQUEST_STATS.set(stats);
}

pub(crate) fn account_name_for(store: &AccountStore, provider: &str, account_id: &str) -> String {
    store.route_account(account_id)
        .filter(|account| account.get("provider").and_then(Value::as_str) == Some(provider))
        .and_then(|account| account.get("displayName").and_then(Value::as_str)
            .map(str::trim).filter(|name| !name.is_empty()).map(str::to_string))
        .unwrap_or_else(|| account_id.to_string())
}

pub(crate) fn normalize_request_display(store: &AccountStore, value: &mut Value) {
    if let Some(entries) = value.get_mut("entries").and_then(Value::as_array_mut) {
        for entry in entries {
            normalize_request_display(store, entry);
        }
        return;
    }
    let provider = value.get("provider").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if value.get("client").and_then(Value::as_str) != Some("checkin_keepalive") || provider.is_empty() {
        return;
    }
    let Some(entry) = value.as_object_mut() else { return };
    // 旧保活行的 clientModel 是备选清单，不是某次调用；只沿用已记录的实际模型。
    let model = ["upstreamModel", "model"].into_iter().find_map(|key| {
        entry.get(key).and_then(Value::as_str).map(str::trim).filter(|model| !model.is_empty())
    }).unwrap_or("").to_string();
    for key in ["model", "clientModel", "upstreamModel"] {
        entry.insert(key.to_string(), json!(model));
    }
    if entry.get("accountName").and_then(Value::as_str).is_none_or(|name| name.trim().is_empty()) {
        let id = entry.get("accountId").and_then(Value::as_str).unwrap_or("").trim();
        if !id.is_empty() {
            let name = account_name_for(store, &provider, id);
            entry.insert("accountName".to_string(), json!(name));
        }
    }
}

fn step_failure_summary(step: &Value) -> Option<String> {
    if let Some(rows) = step.get("failures").and_then(Value::as_array).filter(|rows| !rows.is_empty()) {
        let mut parts = Vec::new();
        for item in rows.iter().take(3) {
            let model = item.get("model").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let msg = item.get("message").or_else(|| item.get("msg"))
                .and_then(Value::as_str).map(str::trim).unwrap_or("");
            match (model.is_empty(), msg.is_empty()) {
                (false, false) => parts.push(format!("{model}: {msg}")),
                (false, true) => parts.push(model.to_string()),
                (true, false) => parts.push(msg.to_string()),
                (true, true) => {}
            }
        }
        if !parts.is_empty() {
            let suffix = if rows.len() > 3 { format!(" 等 {} 个模型失败", rows.len()) } else { String::new() };
            return Some(format!("{}{suffix}", parts.join("；")));
        }
    }
    step.get("msg").and_then(Value::as_str).map(str::trim)
        .filter(|text| !text.is_empty()).map(str::to_string)
}

pub(crate) fn activity_failure_detail(activity: &Value) -> Option<String> {
    if !activity.is_object() {
        return None;
    }
    if let Some(summary) = activity.get("summary").and_then(Value::as_str)
        .map(str::trim).filter(|text| !text.is_empty()) {
        return Some(summary.to_string());
    }
    if activity.get("modelCallsSkipped").and_then(Value::as_bool) == Some(true) {
        if let Some(reason) = activity.get("error").and_then(Value::as_str)
            .map(str::trim).filter(|text| !text.is_empty()) {
            return Some(format!("未调用保活模型：{reason}"));
        }
    }
    let poke = activity.get("poke").unwrap_or(&Value::Null);
    let web = activity.get("webConversation").unwrap_or(&Value::Null);
    let poke_ok = activity.get("pokeSucceeded").and_then(Value::as_bool) == Some(true);
    let web_ok = web.get("succeeded").and_then(Value::as_bool) == Some(true);
    let poke_uncertain = poke.get("uncertain").and_then(Value::as_bool) == Some(true);
    let web_uncertain = web.get("uncertain").and_then(Value::as_bool) == Some(true);
    let mut parts = Vec::new();
    if !poke_ok {
        if let Some(detail) = step_failure_summary(poke) {
            parts.push(format!("模型保活：{detail}"));
        }
    }
    if !web_ok && !(poke_uncertain && web_uncertain) {
        if let Some(detail) = step_failure_summary(web) {
            parts.push(format!("网页会话：{detail}"));
        }
    }
    if parts.is_empty() {
        activity.get("error").and_then(Value::as_str)
            .map(str::trim).filter(|text| !text.is_empty()).map(str::to_string)
    } else {
        Some(parts.join("；"))
    }
}

pub fn record_activity_for(
    provider: &str,
    account_id: &str,
    account_name: &str,
    started_at: i64,
    result: &Result<Value, crate::server::errors::GatewayError>,
    identity: crate::server::request_stats::ApiKeyIdentity,
) {
    use crate::server::request_stats::{NewRequestEntry, RequestSource};
    let Some(stats) = REQUEST_STATS.get() else { return };
    let label = crate::server::core::providers::label_of(provider);
    let body = result.as_ref().ok();
    let model = body.and_then(|value| value.pointer("/activity/pokeModel")).and_then(Value::as_str)
        .map(str::trim).filter(|model| !model.is_empty())
        .or_else(|| body.and_then(|value| value.pointer("/activity/webConversation/model")).and_then(Value::as_str)
            .map(str::trim).filter(|model| !model.is_empty())).unwrap_or("");
    let success = result.as_ref().ok().is_some_and(|value| {
        value.pointer("/activity/pokeSucceeded").and_then(Value::as_bool) == Some(true)
            || value.pointer("/activity/webConversation/succeeded").and_then(Value::as_bool) == Some(true)
    });
    let mut entry = NewRequestEntry::new(model, if success { 200 } else { 502 });
    entry.ts = Some(started_at);
    entry.id = format!("keepalive-{account_id}-{started_at}");
    entry.account_id = account_id.to_string();
    entry.account_name = if account_name.trim().is_empty() { account_id } else { account_name.trim() }.to_string();
    entry.provider = Some(provider.to_string());
    entry.client_model = model.to_string();
    entry.upstream_model = model.to_string();
    entry.client_protocol = "chat_completions".to_string();
    entry.upstream_protocol = "chat_completions".to_string();
    entry.duration_ms = logging::now_ms() - started_at;
    entry.is_test = true;
    entry.source = RequestSource { client: "checkin_keepalive".to_string(), api_key: identity, ..Default::default() };
    let detail = body.and_then(|value| activity_failure_detail(&value["activity"]));
    if !success {
        let skipped = body.and_then(|value| value.pointer("/activity/modelCallsSkipped").and_then(Value::as_bool)) == Some(true);
        entry.status = result.as_ref().err()
            .map(|error| i64::from(error.http_status().as_u16()))
            .unwrap_or(if skipped { 403 } else { 502 });
        let reason = result.as_ref().err()
            .map(|error| error.message.clone())
            .or(detail)
            .or_else(|| body.and_then(|value| value.pointer("/claim/msg").and_then(Value::as_str))
                .map(str::trim).filter(|text| !text.is_empty()).map(str::to_string))
            .unwrap_or_else(|| "日活模型保活未成功".to_string());
        logging::log("[Checkin]", &format!("{label}保活（{}）未成功: {reason}", entry.account_name));
        entry.error = Some(reason);
    } else if let Some(detail) = detail {
        logging::log("[Checkin]", &format!("{label}保活（{}）部分未完成: {detail}", entry.account_name));
    }
    stats.record(entry);
}

/// 对外状态（签到中心快照的 `keepalive` 段与保存响应共用这一份）：
/// `models` 是当前生效链，`defaultModels` 给界面提示"清空即恢复这份"。
pub fn state() -> Value {
    use crate::server::core::{api_keys, key_scope::KeyScope};
    let (models, bound_id) = config::with_raw(|raw| (models_from_raw(raw), binding_id_from_raw(raw)))
        .unwrap_or_else(|| (default_models(), None));
    let providers = crate::server::core::plugin_host::daily_activity_providers();
    let (api_key_id, api_key_defaulted, auth_error) = if let Some(id) = bound_id {
        let err = access_for_id(&id)
            .and_then(|(scope, _)| validate_scope_targets(&providers, &models, &scope))
            .err()
            .map(|error| error.message);
        (Some(id), false, err)
    } else if let Some(entry) = api_keys::first_usable() {
        let id = entry.id.clone();
        let (scope, _) = access_for_entry(entry);
        let err = validate_scope_targets(&providers, &models, &scope).err().map(|error| error.message);
        (Some(id), true, err)
    } else if config::parse::env_api_key_value().is_some() {
        let err = validate_scope_targets(&providers, &models, &KeyScope::default())
            .err()
            .map(|error| error.message);
        (Some("env".to_string()), true, err)
    } else {
        (
            None,
            false,
            Some("日活保活会调用模型，请先在「网关 Key」页创建一把 Key（或设置环境变量 Key）".to_string()),
        )
    };
    json!({
        "models": models,
        "defaultModels": default_models(),
        // 生效的 Key（显式绑定 > 第一把可用 Key）：界面显示的那把就是保活真用的
        "apiKeyId": api_key_id,
        // 是否只是缺省选中（界面可以提示「用的是默认 Key」）
        "apiKeyDefaulted": api_key_defaulted,
        "authError": auth_error,
    })
}
