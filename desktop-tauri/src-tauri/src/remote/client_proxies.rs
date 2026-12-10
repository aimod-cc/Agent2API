//! 远端模式下的本机代理池管理：
//!
//! - 数据独立持久化在 `{config_dir}/desktop-proxies.json`，不启动本机网关、不触碰 `agent2api.db`；
//! - 支持手动 HTTP / SOCKS5 代理 CRUD、批量导入、启停、连通性测试、测试网址设置与本机 EasyClash 同步；
//! - 同时维护「远端账号在本机切号时选择的本机代理」绑定，供 `remote::desktop_launch` 读取与核验，
//!   并在「网络代理 → 本机」的使用情况与删除确认中展示引用关系。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use agent2api_server::server::core::agents::files::write_atomic;
use agent2api_server::server::core::clash::{self, ClashSnapshot, CLASH_UNAVAILABLE};
use agent2api_server::server::core::egress;
use agent2api_server::server::core::proxies::{
    self, normalize_account_proxy, normalize_credential, normalize_host, normalize_non_direct,
    resolve_account_proxy, ProxyResolution, ResolvedProxy,
};
use agent2api_server::server::core::{proxy_pool, proxy_settings};
use agent2api_server::server::logging;

use super::store;

const STORE_FILE: &str = "desktop-proxies.json";
const MAX_NAME_LENGTH: usize = 60;
const MAX_LABEL_LENGTH: usize = 100;
const MAX_URL_LENGTH: usize = 2048;
const MAX_BATCH: usize = 500;
const TEST_TIMEOUT_MS: u64 = 15_000;

const CLASH_READONLY_HINT: &str =
    "该代理来自 EasyClash 同步，请到 EasyClash 中修改名称或端口；本页可启停和测试";
const CLASH_SYNCING_REMOVE_HINT: &str =
    "该代理正在与 EasyClash 同步，不能删除（请到 EasyClash 里删；也可在本页关闭启用）";

static MUTATIONS: Mutex<()> = Mutex::new(());

fn mutation_lock() -> MutexGuard<'static, ()> {
    MUTATIONS.lock().unwrap_or_else(|error| error.into_inner())
}

fn store_path() -> PathBuf {
    crate::gateway::config_dir().join(STORE_FILE)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ClientProxySettings {
    test_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProxyBinding {
    pub server_id: String,
    #[serde(default)]
    pub server_name: String,
    pub provider: String,
    pub account: String,
    #[serde(default)]
    pub account_name: String,
    pub client: String,
    #[serde(default)]
    pub client_label: String,
    pub proxy_id: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProxyDefault {
    pub provider: String,
    pub client: String,
    #[serde(default)]
    pub proxy_id: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ClientProxiesStore {
    items: Vec<Value>,
    settings: ClientProxySettings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    launch_bindings: BTreeMap<String, LaunchProxyBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    launch_defaults: BTreeMap<String, LaunchProxyDefault>,
}

fn read_store_at(path: &Path) -> Result<ClientProxiesStore, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<ClientProxiesStore>(&bytes)
            .map_err(|_| "本机代理配置文件格式无效，请检查 desktop-proxies.json".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(ClientProxiesStore::default())
        }
        Err(error) => Err(format!("读取本机代理配置失败：{error}")),
    }
}

fn write_store_at(path: &Path, data: &ClientProxiesStore) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(data)
        .map_err(|error| format!("编码本机代理配置失败：{error}"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("创建本机配置目录失败：{error}"))?;
    }
    write_atomic(path, &bytes)
}

fn binding_key(server_id: &str, provider: &str, account: &str, client: &str) -> String {
    json!([server_id, provider, account, client]).to_string()
}

fn default_key(provider: &str, client: &str) -> String {
    json!([provider, client]).to_string()
}

fn has_supported_item(items: &[Value], proxy_id: &str) -> bool {
    items.iter().any(|item| {
        is_supported(item) && item.get("id").and_then(Value::as_str) == Some(proxy_id)
    })
}

fn is_manual(item: &Value) -> bool {
    matches!(
        item.get("source").and_then(Value::as_str),
        None | Some("" | "manual" | "custom")
    )
}

fn is_clash(item: &Value) -> bool {
    item.get("source").and_then(Value::as_str) == Some("clash")
}

fn is_supported(item: &Value) -> bool {
    is_manual(item) || is_clash(item)
}

fn is_enabled(item: &Value) -> bool {
    is_supported(item)
        && !matches!(item.get("enabled"), Some(Value::Bool(false)))
        && !matches!(item.get("localDisabled"), Some(Value::Bool(true)))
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
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn display_name(item: &Value, fallback: &str) -> String {
    let name = text_of(item, "name");
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

fn new_id() -> String {
    let mut bytes = [0u8; 6];
    let _ = getrandom::getrandom(&mut bytes);
    let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("cpx_{}_{suffix}", logging::now_ms())
}

fn normalize_item(input: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let Some(object) = input.as_object() else {
        return Err("代理条目必须是对象".to_string());
    };
    if is_clash(input) {
        return Err("EasyClash 出口由「同步 EasyClash」自动导入，不能手工新建".to_string());
    }
    if !is_manual(input) {
        return Err(proxy_pool::RETIRED_HINT.to_string());
    }
    let name = clean_string(object.get("name"), MAX_NAME_LENGTH);
    if name.is_empty() {
        return Err("请填写代理名称".to_string());
    }
    let protocol = clean_string(object.get("protocol"), 10).to_lowercase();
    let protocol = if protocol.is_empty() {
        "http".to_string()
    } else {
        protocol
    };
    if protocol != "http" && protocol != "socks5" {
        return Err("代理协议只支持 http 或 socks5".to_string());
    }
    let host = normalize_host(object.get("host").and_then(Value::as_str).unwrap_or(""))?;
    let non_direct = normalize_non_direct(
        object
            .get("nonDirect")
            .or_else(|| existing.and_then(|item| item.get("nonDirect"))),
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
        "username": normalize_credential(object.get("username"))?,
        "password": normalize_credential(object.get("password"))?,
        "nonDirect": non_direct,
        "createdAt": created_at,
        "updatedAt": now,
        "lastTest": last_test,
    }))
}

fn same_connection(left: &Value, right: &Value) -> bool {
    let host = |value: &Value| normalize_host(&text_of(value, "host")).ok();
    ["protocol", "port", "username", "password"]
        .iter()
        .all(|key| left.get(*key) == right.get(*key))
        && host(left) == host(right)
        && left
            .get("nonDirect")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            == right
                .get("nonDirect")
                .and_then(Value::as_bool)
                .unwrap_or(false)
}

fn resolve_item(item: &Value) -> Option<ProxyResolution> {
    if is_clash(item) {
        return resolve_account_proxy(Some(&json!({
            "source": "clash",
            "listenerUid": text_of(item, "listenerUid"),
        })));
    }
    if !is_manual(item) {
        return Some(ProxyResolution::Failed(
            proxy_pool::RETIRED_HINT.to_string(),
        ));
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

fn resolve_entry(item: &Value, proxy_id: &str) -> Result<ResolvedProxy, String> {
    let name = display_name(item, proxy_id);
    match resolve_item(item) {
        Some(ProxyResolution::Resolved(mut proxy)) => {
            proxy.label = name;
            Ok(proxy)
        }
        Some(ProxyResolution::Failed(reason)) => Err(format!("本机代理「{name}」不可用: {reason}")),
        None => Err(format!("本机代理「{name}」配置不完整")),
    }
}

fn is_deletable_with(item: &Value, snapshot: &ClashSnapshot) -> bool {
    !is_clash(item) || !snapshot.contains_listener(&text_of(item, "listenerUid"))
}

fn describe_item_with(
    item: &Value,
    snapshot: &ClashSnapshot,
    used_by: Vec<Value>,
    used_by_services: Vec<&'static str>,
) -> Value {
    let (resolved, resolve_error) = match resolve_item(item) {
        Some(ProxyResolution::Resolved(proxy)) => (
            json!({
                "protocol": proxy.protocol,
                "host": proxy.host,
                "port": proxy.port_json(),
                "label": proxy.label,
            }),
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
        "usedBy": used_by,
        "usedByServices": used_by_services,
    })
}

fn binding_references(
    bindings: &BTreeMap<String, LaunchProxyBinding>,
    current_server_id: Option<&str>,
) -> HashMap<String, Vec<Value>> {
    let mut map: HashMap<String, Vec<Value>> = HashMap::new();
    for binding in bindings.values() {
        if binding.proxy_id.trim().is_empty() {
            continue;
        }
        let account_label = if binding.account_name.trim().is_empty() {
            binding.account.trim()
        } else {
            binding.account_name.trim()
        };
        let client_label = binding.client_label.trim();
        let same_server = current_server_id.is_some_and(|id| id == binding.server_id);
        let server_prefix = if same_server || binding.server_name.trim().is_empty() {
            ""
        } else {
            binding.server_name.trim()
        };
        let mut parts = Vec::new();
        if !server_prefix.is_empty() {
            parts.push(server_prefix);
        }
        if !account_label.is_empty() {
            parts.push(account_label);
        }
        if !client_label.is_empty() {
            parts.push(client_label);
        }
        let display = if parts.is_empty() {
            binding.account.clone()
        } else {
            parts.join(" · ")
        };
        map.entry(binding.proxy_id.clone()).or_default().push(json!({
            "id": binding.account,
            "name": display,
            "enabled": true,
        }));
    }
    map
}

fn client_update_proxy_id() -> Option<String> {
    let proxy = store::client_update_proxy()?;
    if proxy.get("source").and_then(Value::as_str) != Some("pool") {
        return None;
    }
    proxy
        .get("proxyId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn pool_payload_with(
    data: &ClientProxiesStore,
    snapshot: &ClashSnapshot,
    current_server_id: Option<&str>,
) -> Value {
    let references = binding_references(&data.launch_bindings, current_server_id);
    let update_proxy_id = client_update_proxy_id();
    let items: Vec<Value> = data
        .items
        .iter()
        .filter(|item| is_supported(item))
        .map(|item| {
            let id = text_of(item, "id");
            let used = references.get(&id).cloned().unwrap_or_default();
            let used_services = if update_proxy_id.as_deref() == Some(id.as_str()) {
                vec!["update"]
            } else {
                Vec::new()
            };
            describe_item_with(item, snapshot, used, used_services)
        })
        .collect();
    json!({
        "items": items,
        "clash": proxies::clash_proxy_options(),
    })
}

fn supported_index(items: &[Value], id: &str) -> Result<usize, String> {
    let index = items
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("本机代理「{id}」不存在"))?;
    if !is_supported(&items[index]) {
        return Err(proxy_pool::RETIRED_HINT.to_string());
    }
    Ok(index)
}

fn writable_index(items: &[Value], id: &str) -> Result<usize, String> {
    let index = supported_index(items, id)?;
    if is_clash(&items[index]) {
        return Err(CLASH_READONLY_HINT.to_string());
    }
    Ok(index)
}

fn removable_index_with(
    items: &[Value],
    id: &str,
    snapshot: &ClashSnapshot,
) -> Result<usize, String> {
    let index = supported_index(items, id)?;
    if is_clash(&items[index]) && !is_deletable_with(&items[index], snapshot) {
        return Err(CLASH_SYNCING_REMOVE_HINT.to_string());
    }
    Ok(index)
}

fn sync_clash_at(path: &Path, force: bool) -> (usize, Option<String>) {
    let snapshot = clash::clash_snapshot_with(force);
    if !snapshot.available {
        return (
            0,
            Some(
                snapshot
                    .error
                    .unwrap_or_else(|| CLASH_UNAVAILABLE.to_string()),
            ),
        );
    }
    let _guard = mutation_lock();
    let mut data = match read_store_at(path) {
        Ok(data) => data,
        Err(error) => return (0, Some(error)),
    };
    let now = logging::now_ms();
    let changes = proxy_pool::reconcile_clash_items(&mut data.items, &snapshot, now, new_id);
    if changes > 0 {
        if let Err(error) = write_store_at(path, &data) {
            return (0, Some(error));
        }
    }
    (changes, None)
}

fn create_at(path: &Path, input: &Value) -> Result<(), String> {
    let _guard = mutation_lock();
    let item = normalize_item(input, None)?;
    let mut data = read_store_at(path)?;
    data.items.insert(0, item);
    write_store_at(path, &data)
}

fn create_batch_at(path: &Path, input: &Value) -> Result<Value, String> {
    let entries = input
        .get("items")
        .and_then(Value::as_array)
        .ok_or("批量代理必须是数组")?;
    if entries.is_empty() || entries.len() > MAX_BATCH {
        return Err(format!("每次批量添加需要 1-{MAX_BATCH} 条代理"));
    }
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    let mut added = Vec::new();
    let mut duplicates = Vec::new();
    let mut errors = Vec::new();
    let mut pending = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let item = match normalize_item(entry, None) {
            Ok(item) => item,
            Err(message) => {
                errors.push(json!({ "index": index, "error": message }));
                continue;
            }
        };
        if data
            .items
            .iter()
            .chain(pending.iter())
            .any(|existing| is_manual(existing) && same_connection(existing, &item))
        {
            duplicates.push(index);
        } else {
            added.push(json!({ "index": index, "id": text_of(&item, "id") }));
            pending.push(item);
        }
    }
    if !pending.is_empty() {
        pending.append(&mut data.items);
        data.items = pending;
        write_store_at(path, &data)?;
    }
    Ok(json!({
        "added": added,
        "duplicates": duplicates,
        "errors": errors,
    }))
}

fn update_at(path: &Path, input: &Value) -> Result<(), String> {
    let _guard = mutation_lock();
    let id = clean_string(input.get("id"), MAX_LABEL_LENGTH);
    if id.is_empty() {
        return Err("缺少代理 id".to_string());
    }
    let mut data = read_store_at(path)?;
    let index = writable_index(&data.items, &id)?;
    let next = normalize_item(input, Some(&data.items[index]))?;
    data.items[index] = next;
    write_store_at(path, &data)
}

fn set_enabled_at(path: &Path, id: &str, enabled: bool) -> Result<(String, bool), String> {
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    let index = supported_index(&data.items, id)?;
    let name = display_name(&data.items[index], id);
    let clash = is_clash(&data.items[index]);
    if clash
        && enabled
        && matches!(data.items[index].get("enabled"), Some(Value::Bool(false)))
    {
        return Err("这条在 EasyClash 里是停用的，请到 EasyClash 里打开它".to_string());
    }
    let Some(object) = data.items[index].as_object_mut() else {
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
    write_store_at(path, &data)?;
    Ok((name, enabled))
}

fn remove_at(path: &Path, id: &str, snapshot: &ClashSnapshot) -> Result<String, String> {
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    let index = removable_index_with(&data.items, id, snapshot)?;
    let removed = data.items.remove(index);
    write_store_at(path, &data)?;
    Ok(text_of(&removed, "name"))
}

fn record_test_at(path: &Path, id: &str, result: &egress::ConnectivityResult) -> Result<(), String> {
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    let index = supported_index(&data.items, id)?;
    let Some(object) = data.items[index].as_object_mut() else {
        return Err("代理条目形状异常".to_string());
    };
    object.insert(
        "lastTest".to_string(),
        json!({
            "success": result.success,
            "ip": result.ip,
            "durationMs": result.duration_ms,
            "at": logging::now_ms(),
            "error": result.error,
        }),
    );
    write_store_at(path, &data)
}

fn settings_json(settings: &ClientProxySettings) -> Value {
    json!({
        "testUrl": settings.test_url,
        "defaults": { "testUrl": proxy_settings::DEFAULT_TEST_URL },
    })
}

fn save_settings_at(path: &Path, input: &Value) -> Result<Value, String> {
    if !input.is_object() {
        return Err("代理设置必须是对象".to_string());
    }
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    if let Some(value) = input.get("testUrl") {
        let text = value
            .as_str()
            .ok_or_else(|| "测试网址必须是字符串".to_string())?
            .trim();
        if !text.is_empty() {
            let url = url::Url::parse(text).map_err(|_| "测试网址无效".to_string())?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err("测试网址要以 http:// 或 https:// 开头".to_string());
            }
            if text.chars().count() > MAX_URL_LENGTH {
                return Err("测试网址过长".to_string());
            }
        }
        data.settings.test_url = text.to_string();
    }
    write_store_at(path, &data)?;
    Ok(settings_json(&data.settings))
}

fn effective_test_url_at(path: &Path) -> String {
    let _guard = mutation_lock();
    read_store_at(path)
        .ok()
        .map(|data| data.settings.test_url.trim().to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| proxy_settings::DEFAULT_TEST_URL.to_string())
}

fn resolve_for_test_at(path: &Path, id: &str) -> Result<ResolvedProxy, String> {
    let _ = sync_clash_at(path, true);
    let _guard = mutation_lock();
    let data = read_store_at(path)?;
    let item = data
        .items
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("本机代理「{id}」不存在或已被删除"))?;
    resolve_entry(item, id)
}

fn resolve_launch_proxy_at(
    path: &Path,
    proxy_id: &str,
    refresh_clash: bool,
) -> ProxyResolution {
    if refresh_clash {
        let _ = sync_clash_at(path, true);
    }
    let retry_sync = {
        let _guard = mutation_lock();
        let data = match read_store_at(path) {
            Ok(data) => data,
            Err(error) => return ProxyResolution::Failed(error),
        };
        let Some(item) = data
            .items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(proxy_id))
        else {
            return ProxyResolution::Failed(format!("本机代理「{proxy_id}」不存在或已被删除"));
        };
        if !is_supported(item) {
            return ProxyResolution::Failed(proxy_pool::RETIRED_HINT.to_string());
        }
        if !is_enabled(item) {
            return ProxyResolution::Failed(format!(
                "本机代理「{}」已禁用（请在「网络代理 → 本机」中启用）",
                display_name(item, proxy_id)
            ));
        }
        match resolve_entry(item, proxy_id) {
            Ok(proxy) => return ProxyResolution::Resolved(proxy),
            Err(reason) if !refresh_clash && is_clash(item) => Some(reason),
            Err(reason) => return ProxyResolution::Failed(reason),
        }
    };
    let Some(first_reason) = retry_sync else {
        unreachable!();
    };
    let (changes, _) = sync_clash_at(path, false);
    if changes == 0 {
        return ProxyResolution::Failed(first_reason);
    }
    let _guard = mutation_lock();
    let data = match read_store_at(path) {
        Ok(data) => data,
        Err(error) => return ProxyResolution::Failed(error),
    };
    let Some(item) = data
        .items
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(proxy_id))
    else {
        return ProxyResolution::Failed(first_reason);
    };
    if !is_enabled(item) {
        return ProxyResolution::Failed(format!(
            "本机代理「{}」已禁用（请在「网络代理 → 本机」中启用）",
            display_name(item, proxy_id)
        ));
    }
    match resolve_entry(item, proxy_id) {
        Ok(proxy) => ProxyResolution::Resolved(proxy),
        Err(reason) => ProxyResolution::Failed(reason),
    }
}

/// 供 `remote::desktop_launch` 与 `client_update` 解析本机代理池节点。
pub fn resolve_launch_proxy(proxy_id: &str, refresh_clash: bool) -> ProxyResolution {
    resolve_launch_proxy_at(&store_path(), proxy_id, refresh_clash)
}

/// 生成桌面客户端更新出网代理的展示结构（与服务端 `/api/update/proxy` 同构）。
pub fn describe_client_update_proxy(config: Option<&Value>) -> Value {
    let Some(config) = config.filter(|value| !value.is_null()) else {
        return Value::Null;
    };
    if proxies::is_system_proxy_config(Some(config)) {
        return Value::Null;
    }
    if proxies::is_direct_config(Some(config)) {
        return json!({
            "source": "direct",
            "config": { "source": "direct" },
            "label": "直连",
            "error": Value::Null,
        });
    }
    if config.get("source").and_then(Value::as_str) == Some("pool") {
        let proxy_id = config
            .get("proxyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if proxy_id.is_empty() {
            return json!({
                "source": "pool",
                "label": "解析失败",
                "error": "代理配置缺少 proxyId",
                "config": config,
            });
        }
        return match resolve_launch_proxy(proxy_id, false) {
            ProxyResolution::Resolved(proxy) => json!({
                "source": "pool",
                "label": proxy.label,
                "error": Value::Null,
                "config": { "source": "pool", "proxyId": proxy_id },
            }),
            ProxyResolution::Failed(message) => {
                let fallback_label = {
                    let _guard = mutation_lock();
                    read_store_at(&store_path())
                        .ok()
                        .and_then(|data| {
                            data.items
                                .iter()
                                .find(|item| item.get("id").and_then(Value::as_str) == Some(proxy_id))
                                .map(|item| display_name(item, proxy_id))
                        })
                        .unwrap_or_else(|| "已删除代理".to_string())
                };
                json!({
                    "source": "pool",
                    "label": fallback_label,
                    "error": message,
                    "config": { "source": "pool", "proxyId": proxy_id },
                })
            }
        };
    }
    proxies::describe_account_proxy(Some(config))
}

fn get_launch_binding_at(
    path: &Path,
    server_id: &str,
    provider: &str,
    account: &str,
    client: &str,
) -> Option<String> {
    let _guard = mutation_lock();
    let data = read_store_at(path).ok()?;
    let key = binding_key(server_id, provider, account, client);
    // 1. 单账号优先：该账号已有显式记录时直接沿用（包含显式选过「不使用代理」的空串）
    if let Some(binding) = data.launch_bindings.get(&key) {
        let id = binding.proxy_id.trim();
        return (!id.is_empty()).then(|| id.to_string());
    }
    // 2. 未单独设过的账号：沿用该客户端最近一次选择的默认本机代理
    let def_key = default_key(provider, client);
    if let Some(default) = data.launch_defaults.get(&def_key) {
        let id = default.proxy_id.trim();
        if id.is_empty() {
            return None;
        }
        return has_supported_item(&data.items, id).then(|| id.to_string());
    }
    // 3. 兼容升级前的既有数据：若尚无客户端默认记录，则回退取同客户端最近一次有效账号记录
    data.launch_bindings
        .values()
        .filter(|binding| {
            binding.provider == provider
                && binding.client == client
                && !binding.proxy_id.trim().is_empty()
                && has_supported_item(&data.items, binding.proxy_id.trim())
        })
        .max_by_key(|binding| (binding.server_id == server_id, binding.updated_at))
        .map(|binding| binding.proxy_id.trim().to_string())
}

pub fn get_launch_binding(
    server_id: &str,
    provider: &str,
    account: &str,
    client: &str,
) -> Option<String> {
    get_launch_binding_at(&store_path(), server_id, provider, account, client)
}

#[allow(clippy::too_many_arguments)]
fn save_launch_binding_at(
    path: &Path,
    server_id: &str,
    server_name: &str,
    provider: &str,
    account: &str,
    account_name: &str,
    client: &str,
    client_label: &str,
    proxy_id: Option<&str>,
) -> Result<(), String> {
    let _guard = mutation_lock();
    let mut data = read_store_at(path)?;
    let now = logging::now_ms();
    let key = binding_key(server_id, provider, account, client);
    let def_key = default_key(provider, client);
    let normalized = proxy_id.map(str::trim).unwrap_or("");
    data.launch_bindings.insert(
        key,
        LaunchProxyBinding {
            server_id: server_id.to_string(),
            server_name: server_name.trim().chars().take(100).collect(),
            provider: provider.to_string(),
            account: account.to_string(),
            account_name: account_name.trim().chars().take(128).collect(),
            client: client.to_string(),
            client_label: client_label.trim().chars().take(128).collect(),
            proxy_id: normalized.to_string(),
            updated_at: now,
        },
    );
    data.launch_defaults.insert(
        def_key,
        LaunchProxyDefault {
            provider: provider.to_string(),
            client: client.to_string(),
            proxy_id: normalized.to_string(),
            updated_at: now,
        },
    );
    write_store_at(path, &data)
}

#[allow(clippy::too_many_arguments)]
pub fn save_launch_binding(
    server_id: &str,
    server_name: &str,
    provider: &str,
    account: &str,
    account_name: &str,
    client: &str,
    client_label: &str,
    proxy_id: Option<&str>,
) -> Result<(), String> {
    save_launch_binding_at(
        &store_path(),
        server_id,
        server_name,
        provider,
        account,
        account_name,
        client,
        client_label,
        proxy_id,
    )
}

fn current_pool_payload(current_server_id: Option<&str>) -> Result<Value, String> {
    let snapshot = clash::clash_snapshot();
    let _guard = mutation_lock();
    let data = read_store_at(&store_path())?;
    Ok(pool_payload_with(&data, &snapshot, current_server_id))
}

pub async fn handle(
    connection: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let conn = connection.ok_or("缺少服务器标识，请重新打开页面")?;
    let (profile, _, _) = store::current(Some(conn))?;
    let server_id = profile.id;
    let route = path.split('?').next().unwrap_or(path);
    let payload = body.cloned().unwrap_or_else(|| json!({}));

    match (method.to_ascii_uppercase().as_str(), route) {
        ("GET", "/api/client-proxies/pool") => {
            tokio::task::spawn_blocking(move || {
                let _ = sync_clash_at(&store_path(), false);
                current_pool_payload(Some(&server_id))
            })
            .await
            .map_err(|_| "读取本机代理列表中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool") => {
            tokio::task::spawn_blocking(move || {
                let path = store_path();
                if payload.get("items").is_some() {
                    let report = create_batch_at(&path, &payload)?;
                    let mut out = current_pool_payload(Some(&server_id))?;
                    out["imported"] = report;
                    Ok(out)
                } else {
                    create_at(&path, &payload)?;
                    current_pool_payload(Some(&server_id))
                }
            })
            .await
            .map_err(|_| "保存本机代理中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool/update") => {
            tokio::task::spawn_blocking(move || {
                update_at(&store_path(), &payload)?;
                current_pool_payload(Some(&server_id))
            })
            .await
            .map_err(|_| "更新本机代理中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool/enable") => {
            tokio::task::spawn_blocking(move || {
                let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                if id.trim().is_empty() {
                    return Err("缺少代理 id".to_string());
                }
                let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) else {
                    return Err("缺少 enabled（true / false）".to_string());
                };
                let (name, enabled) = set_enabled_at(&store_path(), id, enabled)?;
                let mut out = current_pool_payload(Some(&server_id))?;
                out["name"] = json!(name);
                out["enabled"] = json!(enabled);
                Ok(out)
            })
            .await
            .map_err(|_| "切换本机代理状态中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool/remove") => {
            tokio::task::spawn_blocking(move || {
                let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                if id.trim().is_empty() {
                    return Err("缺少代理 id".to_string());
                }
                let reset_update_proxy =
                    payload.get("resetUpdateProxy").and_then(Value::as_bool) == Some(true);
                let snapshot = clash::clash_snapshot_with(true);
                let removed = remove_at(&store_path(), id, &snapshot)?;
                let mut update_proxy_reset = false;
                if reset_update_proxy && client_update_proxy_id().as_deref() == Some(id) {
                    if store::set_client_update_proxy(None).is_ok() {
                        update_proxy_reset = true;
                    }
                }
                let mut out = current_pool_payload(Some(&server_id))?;
                out["removed"] = json!(removed);
                out["updateProxyReset"] = json!(update_proxy_reset);
                Ok(out)
            })
            .await
            .map_err(|_| "删除本机代理中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool/sync-clash") => {
            tokio::task::spawn_blocking(move || {
                let (changes, sync_error) = sync_clash_at(&store_path(), true);
                let mut out = current_pool_payload(Some(&server_id))?;
                out["changes"] = json!(changes);
                out["syncError"] = json!(sync_error);
                Ok(out)
            })
            .await
            .map_err(|_| "同步本机 EasyClash 中断".to_string())?
        }
        ("POST", "/api/client-proxies/pool/test") => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.trim().is_empty() {
                return Err("缺少代理 id".to_string());
            }
            let id_for_resolve = id.clone();
            let (proxy, test_url) = tokio::task::spawn_blocking(move || {
                let path = store_path();
                let proxy = resolve_for_test_at(&path, &id_for_resolve)?;
                let test_url = effective_test_url_at(&path);
                Ok::<_, String>((proxy, test_url))
            })
            .await
            .map_err(|_| "准备本机代理测试中断".to_string())??;

            let result = egress::test_connectivity(
                Some(&proxy),
                TEST_TIMEOUT_MS,
                Some(test_url.as_str()),
            )
            .await;

            let id_for_record = id.clone();
            let result_for_record = result.clone();
            let (write_error, items) = tokio::task::spawn_blocking(move || {
                let write_error =
                    record_test_at(&store_path(), &id_for_record, &result_for_record).err();
                let items = current_pool_payload(Some(&server_id))
                    .map(|payload| payload["items"].clone())
                    .unwrap_or_else(|_| json!([]));
                (write_error, items)
            })
            .await
            .map_err(|_| "写入本机代理测试结果中断".to_string())?;

            let mut out = result.to_json();
            out["proxy"] = egress::describe_public(Some(&proxy));
            if let Some(error) = write_error {
                out["saveError"] = json!(error);
            }
            out["items"] = items;
            Ok(out)
        }
        ("POST", "/api/client-proxies/test") => {
            let (proxy, test_url) = tokio::task::spawn_blocking(move || {
                let path = store_path();
                let test_url = effective_test_url_at(&path);
                let mut resolved: Option<ResolvedProxy> = None;
                if let Some(config_value) = payload.get("proxy") {
                    let config = normalize_account_proxy(config_value)
                        .map_err(|error| error.message)?;
                    if let Some(config) = config {
                        let source = config.get("source").and_then(Value::as_str).unwrap_or("");
                        if source == "pool" {
                            let proxy_id = config
                                .get("proxyId")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            resolved = Some(resolve_for_test_at(&path, proxy_id)?);
                        } else if source == proxies::ROTATE_SOURCE {
                            return Err("本机代理测试不支持轮询配置".to_string());
                        } else {
                            if source == "clash" {
                                let _ = clash::clash_snapshot_with(true);
                            }
                            if let Some(resolution) = resolve_account_proxy(Some(&config)) {
                                if let Some(error) = resolution.error() {
                                    return Err(error.to_string());
                                }
                                resolved = resolution.resolved().cloned();
                            }
                        }
                    }
                }
                Ok::<_, String>((resolved, test_url))
            })
            .await
            .map_err(|_| "准备本机代理测试中断".to_string())??;

            let result = egress::test_connectivity(
                proxy.as_ref(),
                TEST_TIMEOUT_MS,
                Some(test_url.as_str()),
            )
            .await;
            let mut out = result.to_json();
            out["proxy"] = egress::describe_public(proxy.as_ref());
            Ok(out)
        }
        ("GET", "/api/client-proxies/settings") => {
            tokio::task::spawn_blocking(move || {
                let _guard = mutation_lock();
                let data = read_store_at(&store_path())?;
                Ok(settings_json(&data.settings))
            })
            .await
            .map_err(|_| "读取本机代理设置中断".to_string())?
        }
        ("POST", "/api/client-proxies/settings") => {
            tokio::task::spawn_blocking(move || save_settings_at(&store_path(), &payload))
                .await
                .map_err(|_| "保存本机代理设置中断".to_string())?
        }
        _ => Err("不支持的本机代理请求".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store_path(tag: &str) -> PathBuf {
        let mut bytes = [0u8; 6];
        let _ = getrandom::getrandom(&mut bytes);
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        std::env::temp_dir().join(format!("agent2api-client-proxies-{tag}-{suffix}.json"))
    }

    #[test]
    fn crud_batch_settings_and_launch_bindings_roundtrip() {
        let path = temp_store_path("crud");
        let _ = fs::remove_file(&path);

        create_at(
            &path,
            &json!({
                "name": "Local HK",
                "protocol": "http",
                "host": "127.0.0.1",
                "port": 7890,
                "enabled": true,
            }),
        )
        .expect("create manual proxy");

        let report = create_batch_at(
            &path,
            &json!({
                "items": [
                    { "name": "Dup HK", "protocol": "http", "host": "127.0.0.1", "port": 7890 },
                    { "name": "Local Socks", "protocol": "socks5", "host": "127.0.0.1", "port": 10808 },
                    { "name": "Bad Port", "protocol": "http", "host": "127.0.0.1", "port": 99999 },
                ]
            }),
        )
        .expect("batch create");
        assert_eq!(report["added"].as_array().unwrap().len(), 1);
        assert_eq!(report["duplicates"].as_array().unwrap().len(), 1);
        assert_eq!(report["errors"].as_array().unwrap().len(), 1);

        let store = read_store_at(&path).expect("read store");
        assert_eq!(store.items.len(), 2);
        let http_id = store
            .items
            .iter()
            .find(|item| item["protocol"] == "http")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Enabled HTTP proxy resolves cleanly for desktop launch
        match resolve_launch_proxy_at(&path, &http_id, false) {
            ProxyResolution::Resolved(proxy) => {
                assert_eq!(proxy.protocol, "http");
                assert_eq!(proxy.host, "127.0.0.1");
                assert_eq!(proxy.port, Some(7890));
                assert_eq!(proxy.label, "Local HK");
            }
            ProxyResolution::Failed(err) => panic!("unexpected resolve failure: {err}"),
        }

        // Launch binding save, read, reference display, and clear
        save_launch_binding_at(
            &path,
            "srv-1",
            "My VPS",
            "antigravity",
            "acc-1",
            "alice@example.com",
            "classic",
            "Antigravity",
            Some(&http_id),
        )
        .expect("save binding");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-1", "classic"),
            Some(http_id.clone())
        );

        let store = read_store_at(&path).expect("read store with binding");
        let refs = binding_references(&store.launch_bindings, Some("srv-1"));
        assert_eq!(refs.get(&http_id).unwrap().len(), 1);
        assert_eq!(
            refs.get(&http_id).unwrap()[0]["name"],
            json!("alice@example.com · Antigravity")
        );

        // Disabling proxy fails launch resolution with clear message
        set_enabled_at(&path, &http_id, false).expect("disable");
        assert!(resolve_launch_proxy_at(&path, &http_id, false)
            .error()
            .is_some_and(|msg| msg.contains("已禁用")));

        // Settings validation and persistence
        assert!(save_settings_at(&path, &json!({ "testUrl": "ftp://example.com" })).is_err());
        let saved_settings =
            save_settings_at(&path, &json!({ "testUrl": "https://cp.cloudflare.com/" }))
                .expect("save settings");
        assert_eq!(saved_settings["testUrl"], json!("https://cp.cloudflare.com/"));
        assert_eq!(effective_test_url_at(&path), "https://cp.cloudflare.com/");

        // Clearing binding removes it
        save_launch_binding_at(
            &path,
            "srv-1",
            "My VPS",
            "antigravity",
            "acc-1",
            "alice@example.com",
            "classic",
            "Antigravity",
            None,
        )
        .expect("clear binding");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-1", "classic"),
            None
        );

        // Removing proxy
        let snapshot = ClashSnapshot {
            available: false,
            dir: None,
            mixed_port: None,
            socks_port: None,
            http_port: None,
            listeners: Vec::new(),
            current_profile_uid: None,
            error: Some(CLASH_UNAVAILABLE.to_string()),
        };
        assert_eq!(remove_at(&path, &http_id, &snapshot).unwrap(), "Local HK");
        assert!(resolve_launch_proxy_at(&path, &http_id, false)
            .error()
            .is_some_and(|msg| msg.contains("不存在或已被删除")));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn launch_binding_prefers_account_and_falls_back_to_client_default() {
        let path = temp_store_path("fallback");
        let _ = fs::remove_file(&path);

        create_at(
            &path,
            &json!({
                "name": "Proxy A",
                "protocol": "http",
                "host": "127.0.0.1",
                "port": 7890,
                "enabled": true,
            }),
        )
        .expect("create proxy A");
        create_at(
            &path,
            &json!({
                "name": "Proxy B",
                "protocol": "http",
                "host": "127.0.0.1",
                "port": 7891,
                "enabled": true,
            }),
        )
        .expect("create proxy B");

        let store = read_store_at(&path).expect("read store");
        let proxy_a = store
            .items
            .iter()
            .find(|item| item["name"] == "Proxy A")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let proxy_b = store
            .items
            .iter()
            .find(|item| item["name"] == "Proxy B")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Account 1 selects Proxy A -> unbound Account 2 inherits Proxy A
        save_launch_binding_at(
            &path,
            "srv-1",
            "Cloud",
            "antigravity",
            "acc-1",
            "a@example.com",
            "classic",
            "Antigravity",
            Some(&proxy_a),
        )
        .expect("save acc-1");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-2", "classic"),
            Some(proxy_a.clone())
        );

        // Account 2 selects Proxy B -> Account 1 keeps Proxy A, unbound Account 3 inherits Proxy B
        save_launch_binding_at(
            &path,
            "srv-1",
            "Cloud",
            "antigravity",
            "acc-2",
            "b@example.com",
            "classic",
            "Antigravity",
            Some(&proxy_b),
        )
        .expect("save acc-2");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-1", "classic"),
            Some(proxy_a.clone())
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-2", "classic"),
            Some(proxy_b.clone())
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-3", "classic"),
            Some(proxy_b.clone())
        );

        // Account 2 explicitly chooses no proxy -> Account 2 & unbound Account 3 see None, Account 1 keeps Proxy A
        save_launch_binding_at(
            &path,
            "srv-1",
            "Cloud",
            "antigravity",
            "acc-2",
            "b@example.com",
            "classic",
            "Antigravity",
            None,
        )
        .expect("clear acc-2");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-2", "classic"),
            None
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-3", "classic"),
            None
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-1", "classic"),
            Some(proxy_a.clone())
        );
        // Empty per-account override is NOT listed in proxy usage references
        let refs = binding_references(&read_store_at(&path).unwrap().launch_bindings, Some("srv-1"));
        assert!(!refs.contains_key(&proxy_b));

        // Account 3 picks Proxy A -> Account 2 STILL remembers explicit no-proxy, Account 4 inherits Proxy A
        save_launch_binding_at(
            &path,
            "srv-1",
            "Cloud",
            "antigravity",
            "acc-3",
            "c@example.com",
            "classic",
            "Antigravity",
            Some(&proxy_a),
        )
        .expect("save acc-3");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-2", "classic"),
            None
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-4", "classic"),
            Some(proxy_a.clone())
        );

        // Disabled default proxy is still inherited (blocks accidental direct launch)
        set_enabled_at(&path, &proxy_a, false).expect("disable proxy A");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-4", "classic"),
            Some(proxy_a.clone())
        );

        // Deleted default proxy returns None for unbound Account 4, while bound Account 1 keeps its ID for warning
        let snapshot = ClashSnapshot {
            available: false,
            dir: None,
            mixed_port: None,
            socks_port: None,
            http_port: None,
            listeners: Vec::new(),
            current_profile_uid: None,
            error: Some(CLASH_UNAVAILABLE.to_string()),
        };
        remove_at(&path, &proxy_a, &snapshot).expect("remove proxy A");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-4", "classic"),
            None
        );
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-1", "classic"),
            Some(proxy_a)
        );

        // Legacy store without launch_defaults falls back to most recent valid account binding
        let mut legacy = read_store_at(&path).expect("read store");
        legacy.launch_defaults.clear();
        legacy.launch_bindings.insert(
            binding_key("srv-1", "antigravity", "acc-9", "classic"),
            LaunchProxyBinding {
                server_id: "srv-1".into(),
                server_name: "Cloud".into(),
                provider: "antigravity".into(),
                account: "acc-9".into(),
                account_name: "legacy@example.com".into(),
                client: "classic".into(),
                client_label: "Antigravity".into(),
                proxy_id: proxy_b.clone(),
                updated_at: 999_999,
            },
        );
        write_store_at(&path, &legacy).expect("write legacy");
        assert_eq!(
            get_launch_binding_at(&path, "srv-1", "antigravity", "acc-10", "classic"),
            Some(proxy_b)
        );

        let _ = fs::remove_file(&path);
    }
}
