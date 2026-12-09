//! 命名代理池：手动地址与 EasyClash 端点按 `{source:'pool', proxyId}` 引用。
//! 条目与最近一次测试结果存于 kv 的 `proxyPool` 保留键。
//! 旧订阅镜像只保留原始记录，不再列出、解析或参与轮询。

use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::{json, Value};

use crate::server::core::proxies::{resolve_account_proxy, ProxyResolution};
use crate::server::db::Db;
use crate::server::logging;

pub mod usage;
mod import;

pub const KV_KEY: &str = "proxyPool";
pub const RETIRED_HINT: &str = "代理订阅与内置代理内核功能已下线，请在「网络代理」页添加 HTTP / SOCKS5 地址或同步 EasyClash，并重新选择代理";

const CLASH_READONLY_HINT: &str = "该代理来自 EasyClash 同步，请到 EasyClash 中修改名称或端口；本页可启停和测试";
const CLASH_SYNCING_REMOVE_HINT: &str = "该代理正在与 EasyClash 同步，不能删除（请到 EasyClash 里删；也可在本页关闭启用）";

const MAX_NAME_LENGTH: usize = 60;
const MAX_LABEL_LENGTH: usize = 100;

static DB: OnceLock<Option<Db>> = OnceLock::new();
static MUTATIONS: Mutex<()> = Mutex::new(());

fn mutation_lock() -> MutexGuard<'static, ()> {
    MUTATIONS.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn install(db: Option<Db>) {
    let _ = DB.set(db);
}

fn database() -> Result<&'static Db, String> {
    DB.get()
        .and_then(Option::as_ref)
        .ok_or_else(|| "代理池数据库不可用".to_string())
}

fn read_items() -> Vec<Value> {
    let Some(db) = DB.get().and_then(Option::as_ref) else {
        return Vec::new();
    };
    db.with(|conn| {
        conn.query_row("SELECT value FROM kv WHERE key = ?1", [KV_KEY], |row| {
            row.get::<_, String>(0)
        })
        .ok()
    })
    .flatten()
    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    .and_then(|value| value.get("items").and_then(Value::as_array).cloned())
    .unwrap_or_default()
}

fn is_manual(item: &Value) -> bool {
    matches!(item.get("source").and_then(Value::as_str), None | Some("" | "manual" | "custom"))
}

fn is_clash(item: &Value) -> bool {
    item.get("source").and_then(Value::as_str) == Some("clash")
}

fn is_supported(item: &Value) -> bool {
    is_manual(item) || is_clash(item)
}

pub(crate) fn raw_items() -> Vec<Value> {
    read_items().into_iter().filter(is_supported).collect()
}

fn write_items(items: &[Value]) -> Result<(), String> {
    let _usage_guard = crate::server::core::usage_query::config::lock();
    let db = database()?;
    let text = serde_json::to_string(&json!({ "items": items }))
        .map_err(|error| format!("编码代理池失败: {error}"))?;
    let written = db
        .with(|conn| {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![KV_KEY, text],
            )
            .map(|_| ())
            .map_err(|error| format!("保存代理池失败: {error}"))
        })
        .ok_or_else(|| "代理池数据库不可用".to_string())?;
    written?;
    crate::server::core::panel_events::notify(crate::server::core::panel_events::Change::Proxies);
    crate::server::core::cloud_sync::auto_sync::notify_change();
    Ok(())
}

fn clean_string(value: Option<&Value>, max: usize) -> String {
    let Some(Value::String(text)) = value else {
        return String::new();
    };
    text.trim().chars().take(max).collect()
}

fn valid_port(value: Option<&Value>) -> Option<u16> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !number.is_finite() || number.fract() != 0.0 || !(1.0..=65535.0).contains(&number) {
        return None;
    }
    Some(number as u16)
}

fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn normalize_item(input: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let Some(object) = input.as_object() else {
        return Err("代理条目必须是对象".to_string());
    };
    if is_clash(input) {
        return Err("EasyClash 出口由「同步 EasyClash」自动导入，不能手工新建".to_string());
    }
    if !is_manual(input) {
        return Err(RETIRED_HINT.to_string());
    }
    let name = clean_string(object.get("name"), MAX_NAME_LENGTH);
    if name.is_empty() {
        return Err("请填写代理名称".to_string());
    }
    let protocol = clean_string(object.get("protocol"), 10).to_lowercase();
    let protocol = if protocol.is_empty() { "http".to_string() } else { protocol };
    if protocol != "http" && protocol != "socks5" {
        return Err("代理协议只支持 http 或 socks5".to_string());
    }
    let host = crate::server::core::proxies::normalize_host(object.get("host").and_then(Value::as_str).unwrap_or(""))?;
    let non_direct = crate::server::core::proxies::normalize_non_direct(
        object.get("nonDirect").or_else(|| existing.and_then(|item| item.get("nonDirect"))),
    )?;
    let Some(port) = valid_port(object.get("port")) else {
        return Err("代理端口必须是 1-65535 的整数".to_string());
    };
    let now = logging::now_ms();
    let id = existing.map(|item| text_of(item, "id")).unwrap_or_default();
    let id = if id.is_empty() { new_id() } else { id };
    let created_at = existing
        .and_then(|item| item.get("createdAt"))
        .and_then(Value::as_i64)
        .unwrap_or(now);
    // 测试结果保留为历史事实，时刻由界面显示，不参与实际选路。
    let last_test = existing
        .and_then(|item| item.get("lastTest"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({
        "id": id,
        "name": name,
        "source": "manual",
        "enabled": !matches!(object.get("enabled"), Some(Value::Bool(false))),
        "protocol": protocol,
        "host": host,
        "port": port,
        "username": crate::server::core::proxies::normalize_credential(object.get("username"))?,
        "password": crate::server::core::proxies::normalize_credential(object.get("password"))?,
        "nonDirect": non_direct,
        "createdAt": created_at,
        "updatedAt": now,
        "lastTest": last_test,
    }))
}

fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(logging::now_ms() as u64);
    hasher.write_u64(std::process::id() as u64);
    let suffix = (hasher.finish() & 0xffff_ffff) as u32;
    format!("px_{}_{suffix:08x}", logging::now_ms())
}

pub fn is_enabled(item: &Value) -> bool {
    is_supported(item)
        && !matches!(item.get("enabled"), Some(Value::Bool(false)))
        && !matches!(item.get("localDisabled"), Some(Value::Bool(true)))
}

pub fn resolve_item(item: &Value) -> Option<ProxyResolution> {
    if is_clash(item) {
        return resolve_account_proxy(Some(&json!({
            "source": "clash",
            "listenerUid": text_of(item, "listenerUid"),
        })));
    }
    if !is_manual(item) {
        return Some(ProxyResolution::Failed(RETIRED_HINT.to_string()));
    }
    resolve_account_proxy(Some(&json!({
        "source": "custom",
        "protocol": text_of(item, "protocol"),
        "host": text_of(item, "host"),
        "port": item.get("port").cloned().unwrap_or(Value::Null),
        "username": text_of(item, "username"),
        "password": text_of(item, "password"),
        "nonDirect": item.get("nonDirect").cloned().unwrap_or(Value::Bool(false)),
    })))
}

pub fn resolve_reference(proxy_id: &str) -> Result<crate::server::core::proxies::ResolvedProxy, String> {
    let item = find_raw(proxy_id)?;
    if !is_supported(&item) {
        return Err(RETIRED_HINT.to_string());
    }
    if !is_enabled(&item) {
        return Err(format!(
            "代理「{}」已禁用（在「网络代理」页启用它）",
            display_name(&item, proxy_id)
        ));
    }
    match resolve_entry(&item, proxy_id) {
        Ok(proxy) => Ok(proxy),
        Err(error) if is_clash(&item) => {
            // EasyClash 同端口刚更换节点但尚未打开界面触发列表同步时，
            // 顺手做一次对账；若原地迁移成功（沿用原 proxy_id），直接重解析生效。
            if sync_clash(false).changes > 0 {
                if let Ok(refreshed) = find_raw(proxy_id) {
                    if !is_enabled(&refreshed) {
                        return Err(format!(
                            "代理「{}」已禁用（在「网络代理」页启用它）",
                            display_name(&refreshed, proxy_id)
                        ));
                    }
                    return resolve_entry(&refreshed, proxy_id);
                }
            }
            Err(error)
        }
        Err(error) => Err(error),
    }
}

pub fn resolve_for_test(proxy_id: &str) -> Result<crate::server::core::proxies::ResolvedProxy, String> {
    let item = find_raw(proxy_id)?;
    match resolve_entry(&item, proxy_id) {
        Ok(proxy) => Ok(proxy),
        Err(error) if is_clash(&item) => {
            if sync_clash(true).changes > 0 {
                if let Ok(refreshed) = find_raw(proxy_id) {
                    return resolve_entry(&refreshed, proxy_id);
                }
            }
            Err(error)
        }
        Err(error) => Err(error),
    }
}

fn display_name(item: &Value, fallback: &str) -> String {
    let name = text_of(item, "name");
    if name.is_empty() { fallback.to_string() } else { name }
}

fn resolve_entry(
    item: &Value,
    proxy_id: &str,
) -> Result<crate::server::core::proxies::ResolvedProxy, String> {
    let name = display_name(item, proxy_id);
    match resolve_item(item) {
        Some(ProxyResolution::Resolved(mut proxy)) => {
            proxy.label = name;
            Ok(proxy)
        }
        Some(ProxyResolution::Failed(reason)) => Err(format!("代理「{name}」不可用: {reason}")),
        None => Err(format!("代理「{name}」配置不完整")),
    }
}

fn is_deletable_with(
    item: &Value,
    snapshot: &crate::server::core::clash::ClashSnapshot,
) -> bool {
    !is_clash(item) || !snapshot.contains_listener(&text_of(item, "listenerUid"))
}

fn describe_item_with(
    item: &Value,
    snapshot: &crate::server::core::clash::ClashSnapshot,
) -> Value {
    let (resolved, resolve_error) = match resolve_item(item) {
        Some(ProxyResolution::Resolved(proxy)) => (
            json!({ "protocol": proxy.protocol, "host": proxy.host, "port": proxy.port_json(), "label": proxy.label }),
            Value::Null,
        ),
        Some(ProxyResolution::Failed(reason)) => (Value::Null, Value::String(reason)),
        None => (Value::Null, Value::String("配置不完整".to_string())),
    };
    json!({
        "id": text_of(item, "id"),
        "name": text_of(item, "name"),
        "source": if is_clash(item) { "clash" } else { "manual" },
        "enabled": is_enabled(item),
        "sourceEnabled": !matches!(item.get("enabled"), Some(Value::Bool(false))),
        "localDisabled": matches!(item.get("localDisabled"), Some(Value::Bool(true))),
        "deletable": is_deletable_with(item, snapshot),
        "listenerUid": text_of(item, "listenerUid"),
        "protocol": text_of(item, "protocol"),
        "host": text_of(item, "host"),
        "port": item.get("port").cloned().unwrap_or(Value::Null),
        "username": text_of(item, "username"),
        "password": text_of(item, "password"),
        "nonDirect": item.get("nonDirect").and_then(Value::as_bool).unwrap_or(false),
        "createdAt": item.get("createdAt").cloned().unwrap_or(Value::from(0)),
        "updatedAt": item.get("updatedAt").cloned().unwrap_or(Value::from(0)),
        "lastTest": item.get("lastTest").cloned().unwrap_or(Value::Null),
        "resolved": resolved,
        "resolveError": resolve_error,
    })
}

pub fn list() -> Vec<Value> {
    let snapshot = crate::server::core::clash::clash_snapshot();
    raw_items()
        .iter()
        .map(|item| describe_item_with(item, &snapshot))
        .collect()
}

fn find_raw(id: &str) -> Result<Value, String> {
    read_items().into_iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("代理「{id}」不存在或已被删除"))
}

pub fn create_batch(input: &Value) -> Result<Value, String> {
    import::create(input)
}

pub fn create(input: &Value) -> Result<(), String> {
    let _guard = mutation_lock();
    let item = normalize_item(input, None)?;
    let mut items = read_items();
    items.insert(0, item.clone());
    write_items(&items)?;
    logging::log("[Proxies]", &format!("✅ 新增代理「{}」", text_of(&item, "name")));
    Ok(())
}

pub fn update(input: &Value) -> Result<(), String> {
    let _guard = mutation_lock();
    let id = clean_string(input.get("id"), MAX_LABEL_LENGTH);
    if id.is_empty() {
        return Err("缺少代理 id".to_string());
    }
    let mut items = read_items();
    let index = writable_index(&items, &id)?;
    let next = normalize_item(input, Some(&items[index]))?;
    items[index] = next.clone();
    write_items(&items)?;
    logging::log("[Proxies]", &format!("✅ 更新代理「{}」", text_of(&next, "name")));
    Ok(())
}

fn writable_index(items: &[Value], id: &str) -> Result<usize, String> {
    let index = items.iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("代理「{id}」不存在"))?;
    if !is_supported(&items[index]) {
        return Err(RETIRED_HINT.to_string());
    }
    if is_clash(&items[index]) {
        return Err(CLASH_READONLY_HINT.to_string());
    }
    Ok(index)
}

fn supported_index(items: &[Value], id: &str) -> Result<usize, String> {
    let index = items.iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("代理「{id}」不存在"))?;
    if !is_supported(&items[index]) {
        return Err(RETIRED_HINT.to_string());
    }
    Ok(index)
}

pub struct EnabledChange {
    pub name: String,
    pub enabled: bool,
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<EnabledChange, String> {
    let _guard = mutation_lock();
    let mut items = read_items();
    let index = supported_index(&items, id)?;
    let name = display_name(&items[index], id);
    let clash = is_clash(&items[index]);
    if clash && enabled && matches!(items[index].get("enabled"), Some(Value::Bool(false))) {
        return Err("这条在 EasyClash 里是停用的，请到 EasyClash 里打开它".to_string());
    }
    let Some(object) = items[index].as_object_mut() else {
        return Err("代理条目形状异常".to_string());
    };
    if clash {
        if enabled {
            object.remove("localDisabled");
        } else {
            object.insert("localDisabled".to_string(), Value::Bool(true));
        }
    } else {
        object.insert("enabled".to_string(), Value::Bool(enabled));
    }
    object.insert("updatedAt".to_string(), Value::from(logging::now_ms()));
    write_items(&items)?;
    logging::log("[Proxies]", &format!("{}代理「{name}」", if enabled { "✅ 启用" } else { "⏸️ 禁用" }));
    Ok(EnabledChange { name, enabled })
}

fn removable_index_with(
    items: &[Value],
    id: &str,
    snapshot: &crate::server::core::clash::ClashSnapshot,
) -> Result<usize, String> {
    let index = supported_index(items, id)?;
    if is_clash(&items[index]) && !is_deletable_with(&items[index], snapshot) {
        return Err(CLASH_SYNCING_REMOVE_HINT.to_string());
    }
    Ok(index)
}

pub fn remove(id: &str) -> Result<String, String> {
    let snapshot = crate::server::core::clash::clash_snapshot_with(true);
    let _guard = mutation_lock();
    let mut items = read_items();
    let index = removable_index_with(&items, id, &snapshot)?;
    let removed = items.remove(index);
    write_items(&items)?;
    let name = text_of(&removed, "name");
    logging::log("[Proxies]", &format!("🗑️ 删除代理「{name}」"));
    Ok(name)
}

pub struct ClashSyncReport {
    pub changes: usize,
    pub error: Option<String>,
}

struct ClashSyncTarget {
    uid: String,
    name: String,
    port: Option<u16>,
    enabled: bool,
    is_mixed: bool,
}

/// 将 EasyClash 快照对账到代理池条目列表（服务端代理池与桌面端本机代理池共用）：
/// 1. 优先按 `listenerUid`（节点名）精确匹配，并记录最新 `port` —— 节点改端口时账号自动跟随；
/// 2. 未命中的非混合端口条目，再按**同 `port`**匹配已消失的旧 EasyClash 条目并原地迁移，
///    保留原 `id` / `createdAt` / `localDisabled`，仅更新 `listenerUid` / `name` / `enabled`
///    并清空过期的 `lastTest` —— 在 EasyClash 里把端口背后换成更快的节点时，绑在该端口上的账号不会断绑；
/// 3. 删除确实不再存在（或重复）的 EasyClash 条目，其余新增项插入顶部。
pub fn reconcile_clash_items(
    items: &mut Vec<Value>,
    snapshot: &crate::server::core::clash::ClashSnapshot,
    now: i64,
    new_id: impl Fn() -> String,
) -> usize {
    let mut targets = Vec::new();
    if let Some(port) = snapshot.mixed_port {
        targets.push(ClashSyncTarget {
            uid: crate::server::core::clash::CLASH_MIXED_UID.to_string(),
            name: crate::server::core::clash::CLASH_MIXED_NAME.to_string(),
            port: Some(port),
            enabled: true,
            is_mixed: true,
        });
    }
    for listener in &snapshot.listeners {
        targets.push(ClashSyncTarget {
            uid: listener.uid.clone(),
            name: listener.name.clone(),
            port: Some(listener.port),
            enabled: listener.enabled,
            is_mixed: false,
        });
    }

    let mut matched_items = std::collections::HashSet::new();
    let mut matched_targets = std::collections::HashSet::new();
    let mut changes = 0usize;

    // 第一轮：按 listenerUid 精确匹配（保留节点换端口自动跟随的既有语义，同时补齐/更新 port 快照）
    for (target_idx, target) in targets.iter().enumerate() {
        let Some(item_idx) = items.iter().enumerate().position(|(idx, item)| {
            !matched_items.contains(&idx)
                && is_clash(item)
                && item.get("listenerUid").and_then(Value::as_str) == Some(target.uid.as_str())
        }) else {
            continue;
        };
        matched_items.insert(item_idx);
        matched_targets.insert(target_idx);
        let current_enabled = !matches!(items[item_idx].get("enabled"), Some(Value::Bool(false)));
        let current_port = valid_port(items[item_idx].get("port"));
        if text_of(&items[item_idx], "name") != target.name
            || current_enabled != target.enabled
            || current_port != target.port
        {
            if let Some(object) = items[item_idx].as_object_mut() {
                object.insert("name".to_string(), json!(target.name));
                object.insert("enabled".to_string(), json!(target.enabled));
                if let Some(port) = target.port {
                    object.insert("port".to_string(), json!(port));
                } else {
                    object.remove("port");
                }
                object.insert("updatedAt".to_string(), json!(now));
            }
            changes += 1;
        }
    }

    // 第二轮：同端口原地迁移（端口未变，仅在 EasyClash 中把该端口指向了新节点）
    for (target_idx, target) in targets.iter().enumerate() {
        if matched_targets.contains(&target_idx) || target.is_mixed {
            continue;
        }
        let Some(target_port) = target.port else {
            continue;
        };
        let Some(item_idx) = items.iter().enumerate().position(|(idx, item)| {
            !matched_items.contains(&idx)
                && is_clash(item)
                && item.get("listenerUid").and_then(Value::as_str)
                    != Some(crate::server::core::clash::CLASH_MIXED_UID)
                && valid_port(item.get("port")) == Some(target_port)
        }) else {
            continue;
        };
        matched_items.insert(item_idx);
        matched_targets.insert(target_idx);
        if let Some(object) = items[item_idx].as_object_mut() {
            object.insert("listenerUid".to_string(), json!(target.uid));
            object.insert("name".to_string(), json!(target.name));
            object.insert("port".to_string(), json!(target_port));
            object.insert("enabled".to_string(), json!(target.enabled));
            object.insert("updatedAt".to_string(), json!(now));
            // 出口节点已更换，旧测速里的出口 IP / 耗时不再有效
            object.insert("lastTest".to_string(), Value::Null);
        }
        changes += 1;
    }

    // 清理未命中的旧 Clash 条目与重复项，其它来源的条目原样保留
    let before = items.len();
    let mut kept = Vec::with_capacity(items.len());
    for (idx, item) in items.drain(..).enumerate() {
        if !is_clash(&item) || matched_items.contains(&idx) {
            kept.push(item);
        }
    }
    *items = kept;
    changes += before - items.len();

    // 第三轮：仍未命中的新出口插入列表顶部
    for (target_idx, target) in targets.iter().enumerate() {
        if matched_targets.contains(&target_idx) {
            continue;
        }
        let mut entry = json!({
            "id": new_id(),
            "name": target.name,
            "source": "clash",
            "listenerUid": target.uid,
            "enabled": target.enabled,
            "createdAt": now,
            "updatedAt": now,
            "lastTest": Value::Null,
        });
        if let Some(port) = target.port {
            entry["port"] = json!(port);
        }
        items.insert(0, entry);
        changes += 1;
    }

    changes
}

pub fn sync_clash(force: bool) -> ClashSyncReport {
    let snapshot = crate::server::core::clash::clash_snapshot_with(force);
    if !snapshot.available {
        return ClashSyncReport {
            changes: 0,
            error: Some(snapshot.error.unwrap_or_else(||
                crate::server::core::clash::CLASH_UNAVAILABLE.to_string())),
        };
    }
    let _guard = mutation_lock();
    let mut items = read_items();
    let now = logging::now_ms();
    let changes = reconcile_clash_items(&mut items, &snapshot, now, new_id);
    if changes > 0 {
        if let Err(error) = write_items(&items) {
            return ClashSyncReport { changes: 0, error: Some(error) };
        }
        logging::log("[Proxies]", &format!("🔄 已同步 EasyClash 出口（{changes} 项变更）"));
    }
    ClashSyncReport { changes, error: None }
}

pub struct TestOutcome {
    pub success: bool,
    pub ip: String,
    pub duration_ms: i64,
    pub error: Option<String>,
}

pub fn record_test(id: &str, result: &TestOutcome) -> Result<(), String> {
    let _guard = mutation_lock();
    let mut items = read_items();
    let index = supported_index(&items, id)?;
    let Some(object) = items[index].as_object_mut() else {
        return Err("代理条目形状异常".to_string());
    };
    object.insert("lastTest".to_string(), json!({
        "success": result.success,
        "ip": result.ip,
        "durationMs": result.duration_ms,
        "at": logging::now_ms(),
        "error": result.error,
    }));
    write_items(&items)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::clash::{ClashListener, ClashSnapshot, CLASH_MIXED_UID, CLASH_UNAVAILABLE};

    fn clash_snapshot(available: bool, mixed_port: Option<u16>, listeners: Vec<ClashListener>) -> ClashSnapshot {
        ClashSnapshot {
            available,
            dir: available.then(|| "/tmp/easyclash".to_string()),
            mixed_port,
            socks_port: None,
            http_port: None,
            listeners,
            current_profile_uid: None,
            error: (!available).then(|| CLASH_UNAVAILABLE.to_string()),
        }
    }

    fn manual_item(id: &str) -> Value {
        json!({
            "id": id,
            "name": "Manual",
            "source": "manual",
            "protocol": "http",
            "host": "127.0.0.1",
            "port": 7890,
            "enabled": true,
        })
    }

    fn clash_item(id: &str, uid: &str, enabled: bool) -> Value {
        json!({
            "id": id,
            "name": format!("Clash-{uid}"),
            "source": "clash",
            "listenerUid": uid,
            "enabled": enabled,
        })
    }

    #[test]
    fn removable_index_allows_detached_clash_and_blocks_live_sync() {
        let items = vec![
            manual_item("px_manual"),
            clash_item("px_mixed", CLASH_MIXED_UID, true),
            clash_item("px_node_off", "node-off", false),
            clash_item("px_node_gone", "node-gone", true),
        ];

        let unavailable = clash_snapshot(false, None, Vec::new());
        assert_eq!(removable_index_with(&items, "px_manual", &unavailable), Ok(0));
        assert_eq!(removable_index_with(&items, "px_mixed", &unavailable), Ok(1));
        assert_eq!(removable_index_with(&items, "px_node_off", &unavailable), Ok(2));
        assert_eq!(describe_item_with(&items[1], &unavailable)["deletable"], json!(true));

        let available_no_mixed = clash_snapshot(
            true,
            None,
            vec![ClashListener {
                uid: "node-off".to_string(),
                name: "node-off".to_string(),
                proxy: "node-off".to_string(),
                port: 18001,
                profile_uid: None,
                enabled: false,
            }],
        );
        assert_eq!(removable_index_with(&items, "px_mixed", &available_no_mixed), Ok(1));
        assert_eq!(removable_index_with(&items, "px_node_gone", &available_no_mixed), Ok(3));
        assert_eq!(
            removable_index_with(&items, "px_node_off", &available_no_mixed),
            Err(CLASH_SYNCING_REMOVE_HINT.to_string())
        );
        assert_eq!(describe_item_with(&items[1], &available_no_mixed)["deletable"], json!(true));
        assert_eq!(describe_item_with(&items[2], &available_no_mixed)["deletable"], json!(false));

        let available_with_mixed = clash_snapshot(true, Some(7890), Vec::new());
        assert_eq!(
            removable_index_with(&items, "px_mixed", &available_with_mixed),
            Err(CLASH_SYNCING_REMOVE_HINT.to_string())
        );
        assert_eq!(describe_item_with(&items[1], &available_with_mixed)["deletable"], json!(false));
    }

    fn listener(name: &str, port: u16, enabled: bool) -> ClashListener {
        ClashListener {
            uid: name.to_string(),
            name: name.to_string(),
            proxy: name.to_string(),
            port,
            profile_uid: None,
            enabled,
        }
    }

    #[test]
    fn reconcile_migrates_swapped_node_on_same_port_in_place() {
        let mut items = vec![
            manual_item("px_manual"),
            json!({
                "id": "px_tw13",
                "name": "🇹🇼 台湾13",
                "source": "clash",
                "listenerUid": "🇹🇼 台湾13",
                "port": 18001,
                "enabled": true,
                "localDisabled": true,
                "createdAt": 100,
                "updatedAt": 100,
                "lastTest": { "success": true, "ip": "143.246.48.28" },
            }),
            json!({
                "id": "px_tw05",
                "name": "🇹🇼 台湾05",
                "source": "clash",
                "listenerUid": "🇹🇼 台湾05",
                "port": 18002,
                "enabled": true,
                "createdAt": 100,
                "updatedAt": 100,
                "lastTest": { "success": true, "ip": "143.246.48.20" },
            }),
        ];
        let snap = clash_snapshot(
            true,
            None,
            vec![
                listener("🇹🇼 台湾12", 18001, true),
                listener("🇹🇼 台湾05", 18002, true),
            ],
        );
        let counter = std::cell::Cell::new(0);
        let changes = reconcile_clash_items(&mut items, &snap, 200, || {
            let n = counter.get() + 1;
            counter.set(n);
            format!("px_new_{n}")
        });

        assert_eq!(changes, 1);
        assert_eq!(counter.get(), 0, "must reuse existing id instead of creating a new one");
        assert_eq!(items.len(), 3);
        let migrated = items.iter().find(|it| it["id"] == "px_tw13").unwrap();
        assert_eq!(migrated["listenerUid"], "🇹🇼 台湾12");
        assert_eq!(migrated["name"], "🇹🇼 台湾12");
        assert_eq!(migrated["port"], 18001);
        assert_eq!(migrated["createdAt"], 100);
        assert_eq!(migrated["updatedAt"], 200);
        assert_eq!(migrated["localDisabled"], true);
        assert!(migrated["lastTest"].is_null(), "stale exit IP test should be cleared");

        let untouched = items.iter().find(|it| it["id"] == "px_tw05").unwrap();
        assert_eq!(untouched["lastTest"]["ip"], "143.246.48.20");
    }

    #[test]
    fn reconcile_keeps_uid_when_node_changes_port_and_does_not_hijack_old_port() {
        let mut items = vec![json!({
            "id": "px_tw13",
            "name": "🇹🇼 台湾13",
            "source": "clash",
            "listenerUid": "🇹🇼 台湾13",
            "port": 18001,
            "enabled": true,
            "createdAt": 100,
            "updatedAt": 100,
            "lastTest": { "success": true, "ip": "143.246.48.28" },
        })];
        // 台湾13 moved from 18001 -> 18009, and 台湾12 took over 18001
        let snap = clash_snapshot(
            true,
            None,
            vec![
                listener("🇹🇼 台湾13", 18009, true),
                listener("🇹🇼 台湾12", 18001, true),
            ],
        );
        let changes = reconcile_clash_items(&mut items, &snap, 300, || "px_new".to_string());
        assert_eq!(changes, 2);
        let moved = items.iter().find(|it| it["id"] == "px_tw13").unwrap();
        assert_eq!(moved["listenerUid"], "🇹🇼 台湾13");
        assert_eq!(moved["port"], 18009);
        assert_eq!(moved["lastTest"]["ip"], "143.246.48.28");

        let created = items.iter().find(|it| it["id"] == "px_new").unwrap();
        assert_eq!(created["listenerUid"], "🇹🇼 台湾12");
        assert_eq!(created["port"], 18001);
    }

    #[test]
    fn reconcile_does_not_migrate_across_different_ports_or_mixed_port() {
        let mut items = vec![
            json!({
                "id": "px_mixed",
                "name": "EasyClash 混合端口",
                "source": "clash",
                "listenerUid": CLASH_MIXED_UID,
                "port": 7897,
                "enabled": true,
                "createdAt": 100,
                "updatedAt": 100,
                "lastTest": Value::Null,
            }),
            json!({
                "id": "px_tw13",
                "name": "🇹🇼 台湾13",
                "source": "clash",
                "listenerUid": "🇹🇼 台湾13",
                "port": 18001,
                "enabled": true,
                "createdAt": 100,
                "updatedAt": 100,
                "lastTest": Value::Null,
            }),
        ];
        // Mixed port removed, 台湾13 (18001) removed, new node on 18009 and another on 7897
        let snap = clash_snapshot(
            true,
            None,
            vec![
                listener("🇹🇼 台湾12", 18009, true),
                listener("🇹🇼 台湾08", 7897, true),
            ],
        );
        let counter = std::cell::Cell::new(0);
        let changes = reconcile_clash_items(&mut items, &snap, 400, || {
            let n = counter.get() + 1;
            counter.set(n);
            format!("px_new_{n}")
        });
        assert_eq!(changes, 4);
        assert!(items.iter().all(|it| it["id"] != "px_tw13" && it["id"] != "px_mixed"));
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn reconcile_backfills_port_on_legacy_item_and_then_supports_in_place_swap() {
        // Legacy item created before `port` was stored on clash pool entries
        let mut items = vec![clash_item("px_legacy", "🇹🇼 台湾14", true)];
        let snap1 = clash_snapshot(true, Some(7897), vec![listener("🇹🇼 台湾14", 18004, true)]);
        let c1 = reconcile_clash_items(&mut items, &snap1, 500, || "px_mixed".to_string());
        assert_eq!(c1, 2); // backfilled port on px_legacy + inserted __mixed__
        let legacy = items.iter().find(|it| it["id"] == "px_legacy").unwrap();
        assert_eq!(legacy["port"], 18004);

        // Second sync with same snapshot must be a no-op
        let c2 = reconcile_clash_items(&mut items, &snap1, 600, || "px_unused".to_string());
        assert_eq!(c2, 0);

        // Now swap 18004 from 台湾14 -> 台湾08: must preserve px_legacy!
        let snap2 = clash_snapshot(true, Some(7897), vec![listener("🇹🇼 台湾08", 18004, true)]);
        let c3 = reconcile_clash_items(&mut items, &snap2, 700, || "px_unused".to_string());
        assert_eq!(c3, 1);
        let migrated = items.iter().find(|it| it["id"] == "px_legacy").unwrap();
        assert_eq!(migrated["listenerUid"], "🇹🇼 台湾08");
        assert_eq!(migrated["name"], "🇹🇼 台湾08");
        assert_eq!(migrated["port"], 18004);
    }
}
