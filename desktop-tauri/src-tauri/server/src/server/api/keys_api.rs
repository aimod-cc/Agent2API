//! 网关 API Key 管理（网关 Key 页）：
//!
//! - `GET    /api/keys`          → `{keys: [{id,name,key,masked,enabled,createdAt,
//!                                  allowedProviders,allowedModels}], authRequired,
//!                                  providers, modelsByProvider}`
//! - `POST   /api/keys`          `{name?, key?, allowedProviders?, allowedModels?}` 新增；
//!                               key 留空自动生成
//! - `PATCH  /api/keys/{id}`     `{name?, enabled?, allowedProviders?, allowedModels?}`
//! - `DELETE /api/keys/{id}`
//!
//! 写接口都返回最新列表。明文 key 随列表返回：这是本机管理界面，用户要能随时复制
//! 某把 Key 给某个客户端；掩码只用于列表折叠展示。
//!
//! ── R9：可用提供商 / 可用模型（参考 OmniProxy）──────────────────
//! 两个白名单数组随记录读写，**空数组 = 不限制**（语义与字段说明见
//! `core::api_keys` 的模块头）。列表响应额外带两个候选表，让界面**不必维护
//! 第二份事实**：
//!   · `providers`（注册表摘要 + 已建的自定义家，形状同为 `{id,label,count}`）——
//!     「可用提供商」多选的候选项。这张表由后端拼整：内置家在注册表里，自定义家
//!     是运行期数据、前端自己凑要另拉一次 `/api/custom-providers` 并对时序（见
//!     `list_json`）。项目里明确禁止维护第二份 provider 清单（见 `account_store`
//!     模块头那段），前端不该烤一份写死的 id 列表；
//!   · `modelsByProvider`（每家 → 对外名清单）—— 「可用模型」多选的候选项。
//!     界面按用户当前勾了哪几家取并集（一家没勾就是空，见 `keys-panel.js`）。
//!     这张表必须由后端给：模型名是各家清单 + 映射别名的合并结果，前端拿不到
//!     这层信息，而 `/api/session` 的 `models` 是跨家**去重**后的对外视图 ——
//!     按家过滤它会漏掉被别家认领的同名模型（论证见
//!     `catalog::models_by_provider` 的说明）。
//!
//! 写入侧在这一层做校验（`is_allowed_provider_id` 判 id 认不认识、元素必须是
//! 字符串），读取侧则一律宽容（理由见 `core::api_keys` 的模块头那条硬不变量：
//! 升级绝不能让已有 Key 失效）。校验放在写入侧而不是 core：core 是「存取 + 判定」，
//! 把「哪些值算合法」集中在一处入口更好改。

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::{api_keys, key_usage};
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

fn entry_json(
    entry: &api_keys::ApiKeyEntry,
    bounds: key_usage::PeriodBounds,
    snapshots: &std::collections::HashMap<String, key_usage::KeyUsageSnapshot>,
    in_flight: &std::collections::HashMap<String, i64>,
) -> Value {
    let mut item = entry.public_json();
    let usage = snapshots
        .get(&entry.id)
        .map(|snap| snap.to_json(entry.usage_limit.as_ref()))
        .unwrap_or_else(|| key_usage::KeyUsageSnapshot::empty(bounds).to_json(entry.usage_limit.as_ref()));
    let active_in_flight = in_flight.get(&entry.id).copied().unwrap_or(0).max(0);
    if let Some(map) = item.as_object_mut() {
        map.insert("usage".to_string(), usage);
        map.insert("inFlight".to_string(), json!(active_in_flight));
    }
    item
}

fn list_json(state: &ServerState) -> Value {
    let entries = api_keys::list();
    let usable_key_count = entries.iter().filter(|entry| entry.is_usable()).count()
        + usize::from(crate::server::config::parse::env_api_key_value().is_some());
    let (bounds, snapshots) = key_usage::snapshots_all();
    let in_flight = key_usage::in_flight_all();
    let keys: Vec<Value> = entries
        .iter()
        .map(|entry| entry_json(entry, bounds, &snapshots, &in_flight))
        .collect();
    // 可用提供商多选的候选：**注册表 + 已建的自定义家**（加一家内置 provider 时
    // 这里自动多一项，前端零改动）。带上 count 让界面能显示「这家有几个账号」——
    // 用户在这里勾「允许哪几家」时，那几家有没有账号是他最需要知道的信息。
    //
    // 自定义家必须在这一层并进来：它是运行期数据（kv 配置里，`custom-` 前缀），
    // 注册表里没有它，而「可用模型」那半边（`modelsByProvider`，见
    // `catalog::models_by_provider`）本来就把自定义家算在内 —— 只并模型不并这家
    // 会让同一响应里的两张候选表自相矛盾（能勾到自定义家的模型，却勾不到它本身）。
    // 让前端自己并也不行：它得另拉一次 `/api/custom-providers` 再处理两份数据的
    // 时序，而注册表那半它本来就拿不到（见模块头「不必维护第二份事实」）。
    //
    // 计数直接复用账号内存增量快照，避免每次打开「网关 Key」页都重算全量账号公开视图。
    let snapshot = state.store().routing_snapshot();
    let count_accounts = |id: &str| {
        snapshot
            .public_accounts
            .iter()
            .filter(|account| crate::server::core::routing::provider_of(account).eq_ignore_ascii_case(id))
            .count()
    };
    // 库里实际出现过的 provider id（去重）：`summary_json` 用它补插件卸载后
    // 的残留家。漏了这一步，已存 Key 的 `allowedProviders` 里那些 id 会因为
    // 不在候选表里而被 `pickedFromOptions` 静默丢掉（保存一次就丢一项）。
    let mut account_providers: Vec<String> = snapshot
        .public_accounts
        .iter()
        .map(|account| crate::server::core::routing::provider_of(account).to_string())
        .collect();
    account_providers.sort();
    account_providers.dedup();
    let mut providers =
        crate::server::core::providers::summary_json(&count_accounts, &account_providers);
    providers.extend(crate::server::core::custom_providers::summary_json(&count_accounts));
    let mut accounts: Vec<Value> = snapshot
        .public_accounts
        .iter()
        .filter_map(|account| {
            let id = crate::server::core::routing::account_id(account)?.trim();
            if id.is_empty() {
                return None;
            }
            let provider = crate::server::core::routing::provider_of(account).to_string();
            let name = crate::server::core::routing::account_name(account, id);
            let enabled = account.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let provider_label = crate::server::core::providers::label_of(&provider);
            Some(json!({
                "id": id,
                "name": name,
                "provider": provider,
                "providerLabel": provider_label,
                "enabled": enabled,
            }))
        })
        .collect();
    accounts.sort_by(|a, b| {
        let ak = (
            a.get("provider").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            a.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            a.get("id").and_then(Value::as_str).unwrap_or(""),
        );
        let bk = (
            b.get("provider").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            b.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            b.get("id").and_then(Value::as_str).unwrap_or(""),
        );
        ak.cmp(&bk)
    });
    let mut routing_groups: Vec<Value> = crate::server::config::routing_profiles()
        .groups
        .values()
        .map(|group| {
            let member_count = group.members.iter().filter(|member| member.included).count();
            json!({
                "id": group.id,
                "name": group.name,
                "model": group.model,
                "memberCount": member_count,
            })
        })
        .collect();
    routing_groups.sort_by(|a, b| {
        let ak = (
            a.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            a.get("model").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
        );
        let bk = (
            b.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
            b.get("model").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
        );
        ak.cmp(&bk)
    });
    json!({
        "keys": keys,
        "authRequired": true,
        "usableKeyCount": usable_key_count,
        "providers": providers,
        "accounts": accounts,
        "routingGroups": routing_groups,
        // 「可用模型」多选的候选：**每家 → 对外名清单**，界面按当前勾了哪几家
        // 取并集（见模块头那一节与 catalog::models_by_provider 的说明）。
        // 一次给全表而不是「按勾选返回并集」：勾选要即时联动，本地取并集零往返，
        // 也避免了「响应回来时用户已经改了勾选」的竞态。
        "modelsByProvider": crate::server::core::providers::catalog::models_by_provider(&state.store()),
    })
}

/// 「可用提供商」白名单里的一个 id 算不算数。
///
/// 两条路都算：内置家（注册表判据 `providers::is_known_provider_id`）与**当前真实
/// 存在**的自定义家（`custom-` 前缀且存储里有记录，判据见
/// `custom_providers::is_custom_provider_id`）。
///
/// 自定义家曾经在候选表里缺席、在写入校验里被拒：界面选不到、手写也会被
/// 400 挡回，而运行期的限制判定（`key_scope::allows_provider`）本来只把 provider id
/// 当字符串比（小写、忽略首尾空白）—— 校验比执行更严，用户看到的就是「自定义家
/// 不能拿来限定 Key」。
///
/// 为什么不放宽成「凡 `custom-` 前缀一律放行」：前缀对不上存储记录的是手改数据塞
/// 进来的死 id（没有协议与基址，转发必然失败），认它等于让一把 Key 的可用范围里
/// 躺着一个永远不可用的家 —— 那正是 `is_custom_provider_id` 要挡的东西。
fn is_allowed_provider_id(id: &str) -> bool {
    crate::server::core::providers::is_known_provider_id(id)
        || crate::server::core::custom_providers::is_custom_provider_id(id)
}

/// 从请求体里读一个白名单数组（`None` = 请求体里没这个键 = **不动**）。
///
/// 三态与 `model_rules` 的 `reasoning` 同一取舍（见那个 handler 的说明）：
/// 键缺失 → `None`（不改），空数组 → `Some(vec![])`（清成不限制），
/// 有内容 → `Some(list)`。一律按「空 = 清空」处理会让旧版前端（它不发这两个键）
/// 每次改名都顺手把限制抹掉 —— 那是静默的数据丢失。
///
/// 元素校验（未知 provider id / 空串）：认不出就 400，而不是静默丢弃 ——
/// 用户勾了一个界面上不存在的 id 只可能是数据坏了，静默丢掉会让他以为设置生效了。
fn parse_allowlist(
    object: &serde_json::Map<String, Value>,
    key: &str,
    check_provider: bool,
) -> Result<Option<Vec<String>>, Response> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let items = match value {
        // null 与空数组同义（都是「清成不限制」）—— JSON 客户端两种写法都常见
        Value::Null => return Ok(Some(Vec::new())),
        Value::Array(items) => items,
        _ => return Err(errors::management_error(400, format!("{key} 必须是字符串数组"))),
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(errors::management_error(400, format!("{key} 的元素必须是字符串")));
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if check_provider && !is_allowed_provider_id(text) {
            return Err(errors::management_error(400, format!("未知的提供商: {text}")));
        }
        if out.iter().any(|known: &String| known.eq_ignore_ascii_case(text)) {
            continue;
        }
        out.push(text.to_string());
    }
    Ok(Some(out))
}

fn parse_exact_allowlist<F>(
    object: &serde_json::Map<String, Value>,
    key: &str,
    validate: F,
    unknown_label: &str,
) -> Result<Option<Vec<String>>, Response>
where
    F: Fn(&str) -> bool,
{
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let items = match value {
        Value::Null => return Ok(Some(Vec::new())),
        Value::Array(items) => items,
        _ => return Err(errors::management_error(400, format!("{key} 必须是字符串数组"))),
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(errors::management_error(400, format!("{key} 的元素必须是字符串")));
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if !validate(text) {
            return Err(errors::management_error(400, format!("未知的{unknown_label}: {text}")));
        }
        if out.iter().any(|known| known == text) {
            continue;
        }
        out.push(text.to_string());
    }
    Ok(Some(out))
}

fn known_account_ids(state: &ServerState) -> std::collections::HashSet<String> {
    state
        .store()
        .routing_snapshot()
        .public_accounts
        .iter()
        .filter_map(|account| {
            crate::server::core::routing::account_id(account)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
        })
        .collect()
}

fn known_routing_group_ids() -> std::collections::HashSet<String> {
    crate::server::config::routing_profiles()
        .groups
        .keys()
        .cloned()
        .collect()
}

fn body_object(body: &Bytes) -> Result<serde_json::Map<String, Value>, Response> {
    let payload = parse_body(body).map_err(|error| errors::management_error(400, error.message))?;
    payload
        .as_object()
        .cloned()
        .ok_or_else(|| errors::management_error(400, "请求体必须是 JSON 对象"))
}

/// 面板管理员已注册时，拒绝让「最后一把启用的 Key」消失（删除或停用）。
///
/// 管理员一注册，`/api/*` 就要求会话或 Key 认证（`require_api_key` 的
/// panel_auth 分支）。桌面壳现在有会话通道（`panel_session`：登录后带
/// `x-panel-token`），**但也有走到 Key 的场合** —— 登录页本身要在没有会话时
/// 打开、会话失效后的兜底、以及 `AGENT2API_ALLOW_NO_KEY` 之类不经过登录的部署。
/// 一把启用的 Key 都不剩时，这些路径全都会被闸门挡在外面，而建 Key 本身也要
/// 先过闸门（死锁）。所以保留这条保护：先建新的、再动旧的。注册前的免鉴权
/// 模式不受影响。
fn guard_last_active_key(entries: &[api_keys::ApiKeyEntry], target_id: &str, action: &str) -> Result<(), Response> {
    if !crate::server::access::panel_auth_enabled() {
        return Ok(());
    }
    let Some(target) = entries.iter().find(|entry| entry.id == target_id) else {
        return Ok(()); // 不存在的 id 交给原有的 404 路径
    };
    if !target.enabled {
        return Ok(()); // 动的是已停用的 Key，启用数不会变
    }
    if entries.iter().filter(|entry| entry.enabled).count() > 1 {
        return Ok(());
    }
    Err(errors::management_error(
        400,
        format!(
            "面板管理员已注册，至少要保留一把启用的网关 Key（桌面端管理界面靠它访问）：请先创建新的 Key，再{action}这一把"
        ),
    ))
}

/// 从请求体里读取 `usageLimit`（三态：键缺失 → `Ok(None)` 不动；`null`/四项全空 → `Ok(Some(None))` 清空；
/// 有效对象 → `Ok(Some(Some(limit)))`）。
fn parse_usage_limit(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<Option<key_usage::KeyUsageLimit>>, Response> {
    let Some(value) = object.get("usageLimit") else {
        return Ok(None);
    };
    key_usage::KeyUsageLimit::parse_strict(value)
        .map(Some)
        .map_err(|message| errors::management_error(400, message))
}

/// 从请求体里读取 `maxConcurrent`（三态：键缺失 → `Ok(None)` 不动；`null`/0 → `Ok(Some(None))` 清空；
/// 正整数 → `Ok(Some(Some(n)))`）。
fn parse_max_concurrent(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<Option<u32>>, Response> {
    let Some(value) = object.get("maxConcurrent") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(None));
    }
    match value.as_u64() {
        Some(0) => Ok(Some(None)),
        Some(n) if n <= u64::from(api_keys::MAX_KEY_CONCURRENT) => Ok(Some(Some(n as u32))),
        Some(_) => Err(errors::management_error(
            400,
            format!("最大并发不能超过 {}", api_keys::MAX_KEY_CONCURRENT),
        )),
        None => Err(errors::management_error(
            400,
            "最大并发必须是非负整数（0 或 null 表示不限制）",
        )),
    }
}

/// 从请求体里读取 `expiresAt`（三态：键缺失 → `Ok(None)` 不动；`null`/0 → `Ok(Some(None))` 永不过期；
/// 正整数毫秒时间戳 → `Ok(Some(Some(ts)))`）。
fn parse_expires_at(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<Option<i64>>, Response> {
    let Some(value) = object.get("expiresAt") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(None));
    }
    match value.as_i64() {
        Some(0) => Ok(Some(None)),
        Some(ts) if ts > 0 => Ok(Some(Some(ts))),
        _ => Err(errors::management_error(
            400,
            "到期时间必须是有效的毫秒时间戳（null 或 0 表示永不过期）",
        )),
    }
}

/// 从请求体里读取单个黑白名单模式字段（三态：键缺失 → `Ok(None)` 不动）。
fn parse_list_mode(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<api_keys::ListMode>, Response> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    api_keys::ListMode::parse_strict(value, key)
        .map(Some)
        .map_err(|message| errors::management_error(400, message))
}

fn parse_list_mode_patch(
    object: &serde_json::Map<String, Value>,
) -> Result<api_keys::KeyListModePatch, Response> {
    Ok(api_keys::KeyListModePatch {
        providers: parse_list_mode(object, "providerListMode")?,
        accounts: parse_list_mode(object, "accountListMode")?,
        routing_groups: parse_list_mode(object, "routingGroupListMode")?,
        models: parse_list_mode(object, "modelListMode")?,
    })
}

/// GET /api/keys
pub async fn list_keys(State(state): State<ServerState>) -> Response {
    match crate::server::core::blocking::run(move || list_json(&state)).await {
        Ok(data) => ok_json(data),
        Err(error) => errors::management_error(error.status_code, error.message),
    }
}

/// POST /api/keys
pub async fn create_key(State(state): State<ServerState>, body: Bytes) -> Response {
    let object = match body_object(&body) {
        Ok(object) => object,
        Err(response) => return response,
    };
    let name = object.get("name").and_then(Value::as_str).unwrap_or("");
    let key = object.get("key").and_then(Value::as_str);
    // 新建时两个键缺失 = 空列表（= 不限制）；这里与 PATCH 的三态不同：
    // 新建的记录本来就没有旧值可保护，「没给」与「给空」结果相同
    let allowed_providers = match parse_allowlist(&object, "allowedProviders", true) {
        Ok(value) => value.unwrap_or_default(),
        Err(response) => return response,
    };
    let live_accounts = known_account_ids(&state);
    let allowed_accounts = match parse_exact_allowlist(
        &object,
        "allowedAccounts",
        |id| live_accounts.contains(id),
        "账号",
    ) {
        Ok(value) => value.unwrap_or_default(),
        Err(response) => return response,
    };
    let live_groups = known_routing_group_ids();
    let allowed_routing_groups = match parse_exact_allowlist(
        &object,
        "allowedRoutingGroups",
        |id| live_groups.contains(id),
        "路由组",
    ) {
        Ok(value) => value.unwrap_or_default(),
        Err(response) => return response,
    };
    let allowed_models = match parse_allowlist(&object, "allowedModels", false) {
        Ok(value) => value.unwrap_or_default(),
        Err(response) => return response,
    };
    let mode_patch = match parse_list_mode_patch(&object) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let list_modes = api_keys::KeyListModes {
        providers: mode_patch.providers.unwrap_or_default(),
        accounts: mode_patch.accounts.unwrap_or_default(),
        routing_groups: mode_patch.routing_groups.unwrap_or_default(),
        models: mode_patch.models.unwrap_or_default(),
    };
    let expires_at = match parse_expires_at(&object) {
        Ok(value) => value.flatten(),
        Err(response) => return response,
    };
    let usage_limit = match parse_usage_limit(&object) {
        Ok(value) => value.flatten(),
        Err(response) => return response,
    };
    let max_concurrent = match parse_max_concurrent(&object) {
        Ok(value) => value.flatten(),
        Err(response) => return response,
    };
    match api_keys::add(
        name,
        key,
        allowed_providers,
        allowed_accounts,
        allowed_routing_groups,
        allowed_models,
        list_modes,
        expires_at,
        usage_limit,
        max_concurrent,
    ) {
        Ok(entry) => {
            logging::log_with_level("[Config]", &format!("✅ 新增 API Key「{}」，客户端需带 Authorization: Bearer <key>", entry.name), "info");
            let mut payload = list_json(&state);
            let created = payload
                .get("keys")
                .and_then(Value::as_array)
                .and_then(|items| items.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(entry.id.as_str())))
                .cloned()
                .unwrap_or_else(|| entry.public_json());
            if let Some(map) = payload.as_object_mut() {
                map.insert("created".to_string(), created);
            }
            ok_json(payload)
        }
        Err(message) => errors::management_error(400, message),
    }
}

/// PATCH /api/keys/{id}
pub async fn update_key(State(state): State<ServerState>, Path(id): Path<String>, body: Bytes) -> Response {
    let object = match body_object(&body) {
        Ok(object) => object,
        Err(response) => return response,
    };
    let name = object.get("name").and_then(Value::as_str);
    let enabled = object.get("enabled").and_then(Value::as_bool);
    // 三态：键缺失 → None（不动）。旧版前端只发 name/enabled，走的就是这条路
    //（所以升级后「改个名字」不会把限制清掉，见 `api_keys::update` 的说明）
    let allowed_providers = match parse_allowlist(&object, "allowedProviders", true) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let existing_entry = api_keys::list().into_iter().find(|entry| entry.id == id);
    let live_accounts = known_account_ids(&state);
    let allowed_accounts = match parse_exact_allowlist(
        &object,
        "allowedAccounts",
        |candidate| {
            live_accounts.contains(candidate)
                || existing_entry
                    .as_ref()
                    .is_some_and(|entry| entry.allowed_accounts.iter().any(|saved| saved == candidate))
        },
        "账号",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let live_groups = known_routing_group_ids();
    let allowed_routing_groups = match parse_exact_allowlist(
        &object,
        "allowedRoutingGroups",
        |candidate| {
            live_groups.contains(candidate)
                || existing_entry
                    .as_ref()
                    .is_some_and(|entry| entry.allowed_routing_groups.iter().any(|saved| saved == candidate))
        },
        "路由组",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let allowed_models = match parse_allowlist(&object, "allowedModels", false) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let list_modes = match parse_list_mode_patch(&object) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expires_at = match parse_expires_at(&object) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let usage_limit = match parse_usage_limit(&object) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_concurrent = match parse_max_concurrent(&object) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(false) = enabled {
        // 停用受与删除同一道约束：它同样会让「启用的 Key」归零
        if let Err(response) = guard_last_active_key(&api_keys::list(), &id, "停用") {
            return response;
        }
    }
    match api_keys::update(
        &id,
        name,
        enabled,
        allowed_providers,
        allowed_accounts,
        allowed_routing_groups,
        allowed_models,
        list_modes,
        expires_at,
        usage_limit,
        max_concurrent,
    ) {
        Ok(entry) => {
            logging::log_with_level(
                "[Config]",
                &format!("API Key「{}」已更新（{}）", entry.name, if entry.enabled { "启用" } else { "停用" }),
                "info",
            );
            ok_json(list_json(&state))
        }
        Err(message) => errors::management_error(404, message),
    }
}

/// DELETE /api/keys/{id}
pub async fn delete_key(State(state): State<ServerState>, Path(id): Path<String>) -> Response {
    if let Err(response) = guard_last_active_key(&api_keys::list(), &id, "删除") {
        return response;
    }
    match api_keys::remove(&id) {
        Ok(()) => {
            let _ = key_usage::clear_key(&id);
            logging::log("[Config]", "API Key 已删除；模型调用仍需携带启用的 Key");
            ok_json(list_json(&state))
        }
        Err(message) => errors::management_error(404, message),
    }
}

/// POST /api/keys/{id}/clone
pub async fn clone_key(State(state): State<ServerState>, Path(id): Path<String>) -> Response {
    match api_keys::clone_entry(&id) {
        Ok(entry) => {
            logging::log_with_level(
                "[Config]",
                &format!("✅ 克隆 API Key 生成「{}」", entry.name),
                "info",
            );
            let mut payload = list_json(&state);
            let created = payload
                .get("keys")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item.get("id").and_then(Value::as_str) == Some(entry.id.as_str()))
                })
                .cloned()
                .unwrap_or_else(|| entry.public_json());
            if let Some(map) = payload.as_object_mut() {
                map.insert("created".to_string(), created);
            }
            ok_json(payload)
        }
        Err(message) if message == "Key 不存在" => errors::management_error(404, message),
        Err(message) => errors::management_error(500, message),
    }
}

/// POST /api/keys/{id}/reset-usage
pub async fn reset_key_usage(State(state): State<ServerState>, Path(id): Path<String>) -> Response {
    let Some(entry) = api_keys::list().into_iter().find(|entry| entry.id == id) else {
        return errors::management_error(404, "Key 不存在");
    };
    if let Err(message) = key_usage::clear_key(&id) {
        return errors::management_error(500, message);
    }
    logging::log_with_level(
        "[Config]",
        &format!("API Key「{}」用量已清零", if entry.name.is_empty() { &entry.id } else { &entry.name }),
        "info",
    );
    ok_json(list_json(&state))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use serde_json::{json, Value};
    use std::sync::{atomic::AtomicBool, Arc};
    use tower::ServiceExt;

    use crate::server::{
        config,
        core::{
            account_store::AccountStore, auth::AuthService, auto_checkin::AutoCheckin,
            billing::BillingService, key_usage, login::LoginService, update::UpdateManager,
            upstream::UpstreamService,
        },
        db::Db,
        http,
        request_stats::{ApiKeyIdentity, NewRequestEntry, RequestSource, RequestStats, Retention},
        ServerState,
    };

    async fn call_json(
        router: &axum::Router,
        method: Method,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(key) = key {
            req = req.header("x-api-key", key);
        }
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = router
            .clone()
            .oneshot(req.body(body).expect("构造请求失败"))
            .await
            .expect("路由响应失败");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .expect("读取响应体失败");
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, json)
    }

    #[test]
    fn api_key_usage_limit_end_to_end() {
        crate::test_support::isolated(
            concat!(module_path!(), "::api_key_usage_limit_end_to_end"),
            || {
                crate::test_support::runtime().block_on(async {
                    let dir = tempfile::tempdir().expect("创建临时目录失败");
                    let db = Db::open(&dir.path().join("agent2api.db")).expect("打开库失败");
                    config::init(Some(db.clone()));
                    key_usage::install(Some(db.clone()));

                    let store = AccountStore::with_db(Some(db.clone()));
                    let auth = AuthService::new(store.clone());
                    let billing = BillingService::new(auth.clone());
                    let stats = Arc::new(RequestStats::with_db(Some(db.clone()), Retention::default));
                    let state = ServerState {
                        port: 0,
                        panel_port: None,
                        host: "127.0.0.1".parse().unwrap(),
                        local_panel: false,
                        config_dir: dir.path().to_path_buf(),
                        ui_dir: None,
                        ui_assets: None,
                        login: LoginService::new(store.clone()),
                        upstream: UpstreamService::new(store.clone(), auth.clone()),
                        auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
                        update: UpdateManager::new(dir.path().join("updates")),
                        store,
                        auth,
                        billing,
                        request_stats: stats.clone(),
                        advertisements: crate::server::core::advertisements::AdvertisementCache::new(Some(db.clone())),
                        docs: crate::server::core::docs::DocsCache::new(Some(db.clone())),
                        panel_events_stop: tokio_util::sync::CancellationToken::new(),
                        drain_cutoff: tokio_util::sync::CancellationToken::new(),
                        db: Some(db.clone()),
                        upgrade_pending: Arc::new(AtomicBool::new(false)),
                        startup_maintenance: Arc::new(AtomicBool::new(false)),
                    };
                    let router = http::router(state);

                    // 1. 先建一把无限制的管理 Key
                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        None,
                        Some(json!({ "name": "管理 Key" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let admin_key = res["data"]["created"]["key"].as_str().unwrap().to_string();

                    // 2. 非法用量限制应返回 400
                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({
                            "name": "非法",
                            "usageLimit": { "metric": "tokens", "daily": 0 }
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::BAD_REQUEST);

                    // 3. 创建带每日 1000 Token 限制的 Key
                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({
                            "name": "限额 Key",
                            "usageLimit": { "metric": "tokens", "daily": 1000 }
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let created = &res["data"]["created"];
                    let key_id = created["id"].as_str().unwrap().to_string();
                    let limited_key = created["key"].as_str().unwrap().to_string();
                    assert_eq!(created["usageLimit"]["metric"], "tokens");
                    assert_eq!(created["usageLimit"]["daily"], 1000);
                    assert_eq!(created["usage"]["exceeded"], false);

                    // 4. PATCH 改名时不带 usageLimit 应原样保留限额
                    let (st, _, res) = call_json(
                        &router,
                        Method::PATCH,
                        &format!("/api/keys/{key_id}"),
                        Some(&admin_key),
                        Some(json!({ "name": "限额 Key v2" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let kept = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert_eq!(kept["usageLimit"]["daily"], 1000);

                    // 5. 带用量限制的 Key 无管理员会话不能访问管理接口（403）
                    let (st, _, body) = call_json(
                        &router,
                        Method::GET,
                        "/api/keys",
                        Some(&limited_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::FORBIDDEN);
                    assert_eq!(body["error"]["code"], "management_access_denied");

                    // 6. 记入一条 1000 Token 成功请求 → 列表显示已达上限
                    let mut entry = NewRequestEntry::new("gpt-4o", 200);
                    entry.id = "req-smoke-1".to_string();
                    entry.total_tokens = 1000;
                    entry.source = RequestSource {
                        client: "smoke".to_string(),
                        api_key: ApiKeyIdentity {
                            id: key_id.clone(),
                            name: "限额 Key v2".to_string(),
                            source: "key".to_string(),
                        },
                        ..Default::default()
                    };
                    stats.record(entry);

                    let (st, _, res) = call_json(
                        &router,
                        Method::GET,
                        "/api/keys",
                        Some(&admin_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let item = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert_eq!(item["usage"]["exceeded"], true);
                    assert_eq!(item["usage"]["exceededPeriod"], "daily");
                    assert_eq!(item["usage"]["daily"]["tokens"], 1000);
                    assert_eq!(item["usage"]["daily"]["requests"], 1);

                    // 7. 模型调用被 429 key_usage_limit_exceeded 拦下，但 /v1/models 仍 200
                    let (st, headers, body) = call_json(
                        &router,
                        Method::POST,
                        "/v1/chat/completions",
                        Some(&limited_key),
                        Some(json!({ "model": "gpt-4o", "messages": [] })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
                    assert_eq!(body["error"]["code"], "key_usage_limit_exceeded");
                    assert!(headers.contains_key("retry-after"));

                    let (st, _, _) = call_json(
                        &router,
                        Method::GET,
                        "/v1/models",
                        Some(&limited_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);

                    // 8. 清零用量后立即恢复，不再返回 429
                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        &format!("/api/keys/{key_id}/reset-usage"),
                        Some(&admin_key),
                        Some(json!({})),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let item = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert_eq!(item["usage"]["exceeded"], false);
                    assert_eq!(item["usage"]["total"]["tokens"], 0);

                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/v1/chat/completions",
                        Some(&limited_key),
                        Some(json!({ "model": "gpt-4o" })),
                    )
                    .await;
                    // 已放行过用量闸门，落到参数校验（缺少 messages → 400）
                    assert_eq!(st, StatusCode::BAD_REQUEST);

                    // 9. 清空用量限制后 usageLimit 归 null，删除 Key 顺带清理台账
                    let (st, _, res) = call_json(
                        &router,
                        Method::PATCH,
                        &format!("/api/keys/{key_id}"),
                        Some(&admin_key),
                        Some(json!({ "usageLimit": null })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let item = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert!(item["usageLimit"].is_null());

                    let (st, _, _) = call_json(
                        &router,
                        Method::DELETE,
                        &format!("/api/keys/{key_id}"),
                        Some(&admin_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);

                    key_usage::install(None);
                });
            },
        );
    }

    #[test]
    fn api_key_max_concurrent_end_to_end() {
        crate::test_support::isolated(
            concat!(module_path!(), "::api_key_max_concurrent_end_to_end"),
            || {
                crate::test_support::runtime().block_on(async {
                    let dir = tempfile::tempdir().expect("创建临时目录失败");
                    let db = Db::open(&dir.path().join("agent2api.db")).expect("打开库失败");
                    config::init(Some(db.clone()));
                    key_usage::install(Some(db.clone()));

                    let store = AccountStore::with_db(Some(db.clone()));
                    let auth = AuthService::new(store.clone());
                    let billing = BillingService::new(auth.clone());
                    let stats = Arc::new(RequestStats::with_db(Some(db.clone()), Retention::default));
                    let state = ServerState {
                        port: 0,
                        panel_port: None,
                        host: "127.0.0.1".parse().unwrap(),
                        local_panel: false,
                        config_dir: dir.path().to_path_buf(),
                        ui_dir: None,
                        ui_assets: None,
                        login: LoginService::new(store.clone()),
                        upstream: UpstreamService::new(store.clone(), auth.clone()),
                        auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
                        update: UpdateManager::new(dir.path().join("updates")),
                        store,
                        auth,
                        billing,
                        request_stats: stats,
                        advertisements: crate::server::core::advertisements::AdvertisementCache::new(Some(db.clone())),
                        docs: crate::server::core::docs::DocsCache::new(Some(db.clone())),
                        panel_events_stop: tokio_util::sync::CancellationToken::new(),
                        drain_cutoff: tokio_util::sync::CancellationToken::new(),
                        db: Some(db.clone()),
                        upgrade_pending: Arc::new(AtomicBool::new(false)),
                        startup_maintenance: Arc::new(AtomicBool::new(false)),
                    };
                    let router = http::router(state);

                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        None,
                        Some(json!({ "name": "管理 Key" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let admin_key = res["data"]["created"]["key"].as_str().unwrap().to_string();

                    // 非法 maxConcurrent 均应返回 400
                    for bad in [json!(-1), json!(1.5), json!("3"), json!(99_999)] {
                        let (st, _, _) = call_json(
                            &router,
                            Method::POST,
                            "/api/keys",
                            Some(&admin_key),
                            Some(json!({ "name": "非法并发", "maxConcurrent": bad })),
                        )
                        .await;
                        assert_eq!(st, StatusCode::BAD_REQUEST);
                    }

                    // 0 归一为 null（不限制）
                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({ "name": "零并发", "maxConcurrent": 0 })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    assert!(res["data"]["created"]["maxConcurrent"].is_null());

                    // 仅设 maxConcurrent = 2（无 usageLimit）
                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({ "name": "并发限流 Key", "maxConcurrent": 2 })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let created = &res["data"]["created"];
                    let key_id = created["id"].as_str().unwrap().to_string();
                    let conc_key = created["key"].as_str().unwrap().to_string();
                    assert_eq!(created["maxConcurrent"], 2);
                    assert_eq!(created["inFlight"], 0);

                    // 仅设并发限制也算受限 Key，不可访问管理接口
                    let (st, _, body) = call_json(
                        &router,
                        Method::GET,
                        "/api/keys",
                        Some(&conc_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::FORBIDDEN);
                    assert_eq!(body["error"]["code"], "management_access_denied");

                    // 占满 2 个在飞请求：列表能读到 inFlight == 2，模型调用返回 429 并带具体数字
                    let lease1 = key_usage::check_and_reserve(&key_id, "并发限流 Key", None, Some(2)).unwrap();
                    let lease2 = key_usage::check_and_reserve(&key_id, "并发限流 Key", None, Some(2)).unwrap();

                    let (st, _, res) = call_json(
                        &router,
                        Method::GET,
                        "/api/keys",
                        Some(&admin_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let item = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert_eq!(item["inFlight"], 2);

                    let (st, headers, body) = call_json(
                        &router,
                        Method::POST,
                        "/v1/chat/completions",
                        Some(&conc_key),
                        Some(json!({ "model": "gpt-4o", "messages": [] })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
                    assert_eq!(body["error"]["code"], "key_concurrency_limit_exceeded");
                    assert!(headers.contains_key("retry-after"));
                    assert!(body["error"]["message"].as_str().unwrap().contains("2 / 2"));

                    // 释放 1 个名额后，越过并发闸门（落到请求体校验 400）
                    drop(lease1);
                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/v1/chat/completions",
                        Some(&conc_key),
                        Some(json!({ "model": "gpt-4o" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::BAD_REQUEST);
                    drop(lease2);

                    // PATCH 不带 maxConcurrent 保留原值；传 0 清为 null
                    let (st, _, res) = call_json(
                        &router,
                        Method::PATCH,
                        &format!("/api/keys/{key_id}"),
                        Some(&admin_key),
                        Some(json!({ "name": "并发限流 Key v2" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let kept = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert_eq!(kept["maxConcurrent"], 2);

                    let (st, _, res) = call_json(
                        &router,
                        Method::PATCH,
                        &format!("/api/keys/{key_id}"),
                        Some(&admin_key),
                        Some(json!({ "maxConcurrent": 0 })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let cleared = res["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == key_id)
                        .unwrap();
                    assert!(cleared["maxConcurrent"].is_null());

                    key_usage::install(None);
                });
            },
        );
    }

    #[test]
    fn api_key_account_and_routing_group_scope_end_to_end() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::api_key_account_and_routing_group_scope_end_to_end"
            ),
            || {
                crate::test_support::runtime().block_on(async {
                    let dir = tempfile::tempdir().expect("创建临时目录失败");
                    let db = Db::open(&dir.path().join("agent2api.db")).expect("打开库失败");
                    config::init(Some(db.clone()));
                    key_usage::install(Some(db.clone()));

                    let store = AccountStore::with_db(Some(db.clone()));
                    let auth = AuthService::new(store.clone());
                    let billing = BillingService::new(auth.clone());
                    let stats = Arc::new(RequestStats::with_db(Some(db.clone()), Retention::default));
                    let state = ServerState {
                        port: 0,
                        panel_port: None,
                        host: "127.0.0.1".parse().unwrap(),
                        local_panel: false,
                        config_dir: dir.path().to_path_buf(),
                        ui_dir: None,
                        ui_assets: None,
                        login: LoginService::new(store.clone()),
                        upstream: UpstreamService::new(store.clone(), auth.clone()),
                        auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
                        update: UpdateManager::new(dir.path().join("updates")),
                        store,
                        auth,
                        billing,
                        request_stats: stats,
                        advertisements: crate::server::core::advertisements::AdvertisementCache::new(Some(db.clone())),
                        docs: crate::server::core::docs::DocsCache::new(Some(db.clone())),
                        panel_events_stop: tokio_util::sync::CancellationToken::new(),
                        drain_cutoff: tokio_util::sync::CancellationToken::new(),
                        db: Some(db.clone()),
                        upgrade_pending: Arc::new(AtomicBool::new(false)),
                        startup_maintenance: Arc::new(AtomicBool::new(false)),
                    };
                    let router = http::router(state);

                    let (st, _, res) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        None,
                        Some(json!({ "name": "管理员" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let admin_key = res["data"]["created"]["key"].as_str().unwrap().to_string();

                    // 1. 创建两家自定义提供商及其各自账号与模型
                    let (st, _, res1) = call_json(
                        &router,
                        Method::POST,
                        "/api/custom-providers",
                        Some(&admin_key),
                        Some(json!({
                            "name": "ProviderA",
                            "protocol": "chat_completions",
                            "baseUrl": "https://a.example.invalid/v1",
                            "apiKey": "sk-provider-a"
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let prov_a = res1["data"]["provider"]["id"].as_str().unwrap().to_string();
                    let acct_a = res1["data"]["account"]["id"].as_str().unwrap().to_string();

                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/custom-providers/models",
                        Some(&admin_key),
                        Some(json!({
                            "providerId": prov_a,
                            "models": [{ "id": "model-a", "enabled": true, "reasoning": "" }],
                            "mappings": []
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);

                    let (st, _, res2) = call_json(
                        &router,
                        Method::POST,
                        "/api/custom-providers",
                        Some(&admin_key),
                        Some(json!({
                            "name": "ProviderB",
                            "protocol": "chat_completions",
                            "baseUrl": "https://b.example.invalid/v1",
                            "apiKey": "sk-provider-b"
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let prov_b = res2["data"]["provider"]["id"].as_str().unwrap().to_string();
                    let acct_b = res2["data"]["account"]["id"].as_str().unwrap().to_string();

                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/custom-providers/models",
                        Some(&admin_key),
                        Some(json!({
                            "providerId": prov_b,
                            "models": [{ "id": "model-b", "enabled": true, "reasoning": "" }],
                            "mappings": []
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);

                    // 2. 创建两个对话路由组
                    let grp_a = config::RoutingGroup {
                        id: "grp-alpha".into(),
                        name: "Alpha 池".into(),
                        model: "pool-alpha".into(),
                        description: String::new(),
                        owned_by: None,
                        matchers: Vec::new(),
                        strategy: "order".into(),
                        sticky: "off".into(),
                        priority: None,
                        members: vec![config::RoutingMember {
                            id: "mem-a".into(),
                            provider: prov_a.clone(),
                            model: "model-a".into(),
                            included: true,
                            accounts: vec![acct_a.clone()],
                            account_scope: None,
                            excluded_accounts: Vec::new(),
                            account_order_mode: None,
                            effort: None,
                            weight: 1,
                        }],
                    };
                    let grp_b = config::RoutingGroup {
                        id: "grp-beta".into(),
                        name: "Beta 池".into(),
                        model: "pool-beta".into(),
                        description: String::new(),
                        owned_by: None,
                        matchers: Vec::new(),
                        strategy: "order".into(),
                        sticky: "off".into(),
                        priority: None,
                        members: vec![config::RoutingMember {
                            id: "mem-b".into(),
                            provider: prov_b.clone(),
                            model: "model-b".into(),
                            included: true,
                            accounts: vec![acct_b.clone()],
                            account_scope: None,
                            excluded_accounts: Vec::new(),
                            account_order_mode: None,
                            effort: None,
                            weight: 1,
                        }],
                    };
                    let empty_rev = config::routing_groups::revision(None);
                    config::routing_groups::save(&grp_a.id, Some(grp_a.clone()), &empty_rev)
                        .expect("保存路由组 A 失败");
                    config::routing_groups::save(&grp_b.id, Some(grp_b.clone()), &empty_rev)
                        .expect("保存路由组 B 失败");

                    // 3. GET /api/keys 应包含 accounts 与 routingGroups 候选列表
                    let (st, _, list_res) = call_json(
                        &router,
                        Method::GET,
                        "/api/keys",
                        Some(&admin_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    assert!(list_res["data"]["accounts"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|a| a["id"] == acct_a));
                    assert!(list_res["data"]["routingGroups"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|g| g["id"] == "grp-alpha"));

                    // 4. 非法账号或路由组 ID 应被 400 拦截
                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({ "name": "坏账号", "allowedAccounts": ["missing-acct"] })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::BAD_REQUEST);
                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({ "name": "坏路由组", "allowedRoutingGroups": ["missing-grp"] })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::BAD_REQUEST);

                    // 5. 仅绑定路由组 grp-alpha 的 Key：/v1/models 仅可见 pool-alpha，不可见普通模型与 pool-beta
                    let grp_key = "sk-scope-group-only-01";
                    let (st, _, created_grp) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({
                            "name": "路由组专用",
                            "key": grp_key,
                            "allowedRoutingGroups": ["grp-alpha"]
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let grp_key_id = created_grp["data"]["created"]["id"].as_str().unwrap().to_string();

                    let (st, _, v1_grp) = call_json(
                        &router,
                        Method::GET,
                        "/v1/models",
                        Some(grp_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let ids: Vec<String> = v1_grp["data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|m| m["id"].as_str().map(str::to_string))
                        .collect();
                    assert_eq!(ids, vec!["pool-alpha".to_string()]);

                    // 6. 仅绑定指定账号 acct_a 的 Key：/v1/models 仅可见 ProviderA 下的 model-a 与 pool-alpha，不可见 ProviderB
                    let acct_key = "sk-scope-acct-only-01";
                    let (st, _, _) = call_json(
                        &router,
                        Method::POST,
                        "/api/keys",
                        Some(&admin_key),
                        Some(json!({
                            "name": "单账号专用",
                            "key": acct_key,
                            "allowedAccounts": [acct_a]
                        })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);

                    let (st, _, v1_acct) = call_json(
                        &router,
                        Method::GET,
                        "/v1/models",
                        Some(acct_key),
                        None,
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let acct_ids: Vec<String> = v1_acct["data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|m| m["id"].as_str().map(str::to_string))
                        .collect();
                    assert!(acct_ids.contains(&"model-a".to_string()));
                    assert!(acct_ids.contains(&"pool-alpha".to_string()));
                    assert!(!acct_ids.contains(&"model-b".to_string()));
                    assert!(!acct_ids.contains(&"pool-beta".to_string()));

                    // 7. PATCH 省略新字段时，既有绑定应完整保留（三态协议）
                    let (st, _, patched) = call_json(
                        &router,
                        Method::PATCH,
                        &format!("/api/keys/{grp_key_id}"),
                        Some(&admin_key),
                        Some(json!({ "name": "路由组专用 v2" })),
                    )
                    .await;
                    assert_eq!(st, StatusCode::OK);
                    let kept = patched["data"]["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| item["id"] == grp_key_id)
                        .unwrap();
                    assert_eq!(kept["allowedRoutingGroups"], json!(["grp-alpha"]));

                    key_usage::install(None);
                });
            },
        );
    }
}
