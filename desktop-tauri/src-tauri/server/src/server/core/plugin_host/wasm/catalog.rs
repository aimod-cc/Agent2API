use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use agent2api_provider_protocol as proto;
use serde_json::Value;

use crate::server::core::account_store::plugin_accounts;
use crate::server::core::providers::adapter::ProviderAdapter;

const KEY: &str = "host.catalog.v1";
const SNAPSHOT_TTL: Duration = Duration::from_secs(1);
static GATE: Mutex<()> = Mutex::new(());

struct Snapshot {
    revision: u64,
    data_version: i64,
    at: Instant,
    rows: Arc<BTreeMap<i64, (String, Arc<CatalogEntry>)>>,
    accounts: Arc<BTreeMap<String, Arc<CatalogEntry>>>,
    merged: Arc<OnceLock<proto::ModelList>>,
}

struct CatalogEntry {
    raw: Value,
    list: proto::ModelList,
}

#[derive(Default)]
struct ProviderSlot {
    build: Mutex<()>,
    state: RwLock<Option<Arc<Snapshot>>>,
}

fn snapshots() -> &'static Mutex<HashMap<String, Arc<ProviderSlot>>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Arc<ProviderSlot>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn slot_for(provider: &str) -> Option<Arc<ProviderSlot>> {
    let mut table = snapshots().lock().ok()?;
    Some(table.entry(provider.into()).or_default().clone())
}

fn snapshot(provider: &str) -> Option<Arc<Snapshot>> {
    snapshot_checked(provider, false)
}

fn snapshot_checked(provider: &str, force_check: bool) -> Option<Arc<Snapshot>> {
    let store = plugin_accounts::shared()?;
    let slot = slot_for(provider)?;
    snapshot_with_store_at(provider, &store, &slot, Instant::now(), force_check)
}

fn fresh_snapshot(slot: &ProviderSlot, revision: u64, now: Instant) -> Option<Arc<Snapshot>> {
    let guard = slot.state.read().ok()?;
    guard
        .as_ref()
        .filter(|cached| cached.revision == revision && now.saturating_duration_since(cached.at) < SNAPSHOT_TTL)
        .cloned()
}

fn snapshot_with_store_at(
    provider: &str,
    store: &crate::server::core::account_store::AccountStore,
    slot: &ProviderSlot,
    now: Instant,
    force_check: bool,
) -> Option<Arc<Snapshot>> {
    if !force_check {
        let revision = store.plugin_state_revision();
        if let Some(cached) = fresh_snapshot(slot, revision, now) {
            return Some(cached);
        }
    }
    crate::server::core::blocking::in_place(|| {
        // 按提供商串行化重建，并在锁内二次检查缓存，避免高并发惊群重复查库与解密。
        let _build = slot.build.lock().unwrap_or_else(|error| error.into_inner());
        if !force_check {
            let revision = store.plugin_state_revision();
            if let Some(cached) = fresh_snapshot(slot, revision, now) {
                return Some(cached);
            }
        }
        let prev = slot.state.read().ok().and_then(|guard| guard.clone());
        let previous = prev.as_ref().map(|current| (current.revision, current.data_version));
        let changes = store.catalog_state_changes(provider, KEY, previous)?;
        let (rows, accounts, merged) = if !changes.replace && changes.rows.is_empty() {
            match prev.as_ref() {
                Some(current) => (current.rows.clone(), current.accounts.clone(), current.merged.clone()),
                None => (Arc::default(), Arc::default(), Arc::default()),
            }
        } else {
            let mut next_rows = if changes.replace {
                BTreeMap::new()
            } else {
                prev.as_ref().map(|current| (*current.rows).clone()).unwrap_or_default()
            };
            let mut changed = changes.replace;
            for (rowid, entry) in changes.rows {
                changed |= update_catalog_row(&mut next_rows, rowid, entry);
            }
            if !changed {
                match prev.as_ref() {
                    Some(current) => (current.rows.clone(), current.accounts.clone(), current.merged.clone()),
                    None => (Arc::default(), Arc::default(), Arc::default()),
                }
            } else {
                let accounts = Arc::new(next_rows.values().cloned().collect());
                (Arc::new(next_rows), accounts, Arc::default())
            }
        };
        let current = Arc::new(Snapshot {
            revision: changes.revision,
            data_version: changes.data_version,
            at: now,
            rows,
            accounts,
            merged,
        });
        if let Ok(mut guard) = slot.state.write() {
            // 密钥读取异常时按失败闭合返回，但不固化游标，密钥恢复后下次读取即可自动恢复。
            *guard = if changes.has_key_error { None } else { Some(current.clone()) };
        }
        Some(current)
    })
}

fn update_catalog_row(
    rows: &mut BTreeMap<i64, (String, Arc<CatalogEntry>)>,
    rowid: i64,
    entry: Option<(String, Value)>,
) -> bool {
    if let Some((id, raw)) = entry {
        if rows.get(&rowid).is_some_and(|(old_id, old)| old_id == &id && old.raw == raw) {
            return false;
        }
        if let Ok(list) = list(raw.clone()) {
            rows.insert(rowid, (id, Arc::new(CatalogEntry { raw, list })));
            return true;
        }
    }
    // 账号被删除、停用、清除凭据或目录损坏时立即撤回缓存权限。
    rows.remove(&rowid).is_some()
}

pub(crate) fn enabled(provider: &str) -> bool { super::has_capability(provider, "catalog.accounts.v1") }

// OfficeAce、ChatGLM、LobsterAI、Loomy 与 Tabbit 两站的官方目录控制展示，旧合法点名请求仍由上游判断；
// Tabbit 插件在本账号快照中解析 slug/display_name，宿主的 id-only 门不能拒绝合法展示名。
// Accio 两站由各自插件按当前账号目录严格解析 id/name/upstreamKey，宿主的 id-only 门不能拒绝合法别名。
// MonkeyCode 两站分别在当前账号快照中严格映射唯一 UUID，分页展示清单不授予任务来源。
// 千问两站分别展示完整 qwork 目录，由插件在原账号快照按 id/name/upstreamKey 解析并核对权益。
// ZCode 两站的客户端目录与赠送套餐模型只供各自账号展示，合法点名请求仍由原上游判断。
// 账号快照只负责聚合与隔离，其它提供商仍执行原有使用资格门。
fn enforces_permissions(provider: &str) -> bool { !matches!(provider, "officeace" | "chatglm" | "lobsterai" | "loomy" | "tabbit" | "tabbit-intl" | "accio" | "accio-cn" | "monkeycode" | "monkeycode-intl" | "qwenwork" | "qwenwork-intl" | "zcode" | "zcode-intl") && enabled(provider) }

pub(super) fn cached(provider: &str, account: &str) -> Result<Value, proto::WireError> {
    let store = plugin_accounts::shared().ok_or_else(|| super::error("账号存储尚未就绪"))?;
    let state = store.plugin_state(provider, account, KEY).map_err(super::error)?;
    Ok(state["value"].clone())
}

fn list(value: Value) -> Result<proto::ModelList, proto::WireError> {
    if value.to_string().len() > 256 * 1024 { return Err(super::error("账号目录超过大小限制")); }
    let list: proto::ModelList = serde_json::from_value(value).map_err(|_| super::errors::protocol())?;
    if !list.meta.remote || list.meta.refreshed_at < 0 || list.models.len() > 4096
        || list.models.iter().any(|model| model["id"].as_str().is_none_or(|id| id.trim().is_empty() || id.len() > 512)) {
        return Err(super::errors::protocol());
    }
    Ok(list)
}

pub(crate) fn save(provider: &str, account: &str, value: Value) -> Result<usize, proto::WireError> {
    let list = list(value)?;
    let _gate = GATE.lock().map_err(|_| super::error("目录写入不可用"))?;
    let store = plugin_accounts::shared().ok_or_else(|| super::error("账号存储尚未就绪"))?;
    let count = list.models.len();
    let old = store.plugin_state(provider, account, KEY).map_err(super::error)?;
    if old["value"]["meta"]["refreshed_at"].as_i64().is_some_and(|at| at > list.meta.refreshed_at) {
        return Ok(old["value"]["models"].as_array().map(Vec::len).unwrap_or(0));
    }
    let next = serde_json::to_value(&list).map_err(|_| super::errors::protocol())?;
    let result = store.plugin_state_compare_exchange(provider, account, KEY,
        old["revision"].as_u64().unwrap_or(0), 1, next).map_err(super::error)?;
    if result["updated"] != true { return Err(super::error("账号目录已被另一轮刷新，请重试")); }
    rebuild(provider);
    Ok(count)
}

fn merge(target: &mut Value, source: &Value) {
    for key in ["supportsToolCall", "supportsImages", "supportsVideo", "supportsReasoning"] {
        if source[key] == true { target[key] = Value::Bool(true); }
    }
    if target.get("toolEmulation").is_none_or(Value::is_null)
        && source.get("toolEmulation").is_some_and(|value| !value.is_null())
    {
        target["toolEmulation"] = source["toolEmulation"].clone();
    }
    for key in ["maxInputTokens", "maxOutputTokens"] {
        if let Some(value) = source[key].as_u64() {
            if value > target[key].as_u64().unwrap_or(0) { target[key] = Value::from(value); }
        }
    }
    if let Some(levels) = source["reasoningEffortLevels"].as_array() {
        let mut combined = target["reasoningEffortLevels"].as_array().cloned().unwrap_or_default();
        for level in levels { if !combined.contains(level) { combined.push(level.clone()); } }
        target["reasoningEffortLevels"] = Value::Array(combined);
    }
}

pub(crate) fn aggregate(provider: &str) -> Option<proto::ModelList> {
    let snapshot = snapshot(provider)?;
    Some(snapshot.merged.get_or_init(|| aggregate_snapshot(&snapshot)).clone())
}

fn aggregate_snapshot(snapshot: &Snapshot) -> proto::ModelList {
    let mut models = BTreeMap::new();
    let mut at = 0;
    for entry in snapshot.accounts.values() {
        let list = &entry.list;
        at = at.max(list.meta.refreshed_at);
        for model in &list.models {
            if let Some(id) = model["id"].as_str() {
                let entry = models.entry(id.to_ascii_lowercase()).or_insert_with(|| model.clone());
                merge(entry, model);
            }
        }
    }
    proto::ModelList { models: models.into_values().collect(),
        meta: proto::CatalogMeta { remote: true, refreshed_at: at } }
}

pub(crate) fn rebuild(provider: &str) {
    // 保留提供商槽位并走 force_check 增量核对，避免单账号刷新触发整家全量重扫。
    if let Some(snapshot) = snapshot_checked(provider, true) {
        let list = snapshot.merged.get_or_init(|| aggregate_snapshot(&snapshot)).clone();
        super::super::rpc_cache::set_remote(provider, list);
    }
}

pub(crate) fn route_allowed(account: &Value, model: &str) -> Option<bool> {
    let provider = account["provider"].as_str()?;
    if !enforces_permissions(provider) || model.is_empty() { return None; }
    let permissions = &account["pluginModelPermissions"];
    if permissions["known"] != true { return None; }
    Some(permissions["models"].as_array()?.iter().any(|id| id.as_str().is_some_and(|id| id.eq_ignore_ascii_case(model))))
}

pub(crate) fn allowed(provider: &str, account: &str, model: &str) -> Option<bool> {
    if !enforces_permissions(provider) || model.is_empty() { return None; }
    let snapshot = snapshot(provider)?;
    let entry = snapshot.accounts.get(account)?;
    Some(entry.list.models.iter().any(|candidate| candidate["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(model))))
}

pub(crate) async fn ensure(adapter: &super::super::RpcAdapter, account: &str, model: &str) -> Result<(), crate::server::errors::GatewayError> {
    if !enforces_permissions(adapter.provider_id()) { return Ok(()) }
    let store = plugin_accounts::shared().ok_or_else(|| crate::server::errors::GatewayError::with_status(503, "账号存储尚未就绪"))?;
    if allowed(adapter.provider_id(), account, model).is_none() {
        let _ = adapter.refresh_models(&store, account, false).await;
    }
    match allowed(adapter.provider_id(), account, model) {
        Some(true) => Ok(()),
        Some(false) => Err(crate::server::errors::GatewayError::with_status(403, "当前账号没有该模型的使用权限")
            .with_code("account_model_unavailable")),
        None => Err(crate::server::errors::GatewayError::with_status(503, "当前账号的模型权限尚未取得，未使用其他账号的目录代替")
            .with_code("account_model_permissions_unknown")),
    }
}

pub(crate) async fn refresh_all(adapter: &super::super::RpcAdapter, force: bool) -> crate::server::core::providers::adapter::ModelRefreshOutcome {
    use crate::server::core::providers::adapter::ModelRefreshOutcome;
    let Some(store) = plugin_accounts::shared() else { return ModelRefreshOutcome::failed("账号存储尚未就绪") };
    let accounts = store.maintenance_accounts_for_provider(adapter.provider_id());
    let mut refreshed = false;
    let mut failures = Vec::new();
    for account in accounts {
        let Some(id) = account["id"].as_str() else { continue };
        let result = adapter.refresh_models(&store, id, force).await;
        refreshed |= result.refreshed;
        if let Some(message) = result.message { failures.push(message); }
    }
    rebuild(adapter.provider_id());
    let count = super::super::rpc_cache::models_for(adapter.provider_id()).map(|models| models.len()).unwrap_or(0);
    ModelRefreshOutcome { refreshed, count, message: (!failures.is_empty()).then(|| format!("部分账号目录未刷新：{}", failures.join("；"))) }
}

#[cfg(test)]
mod cpu_cache_tests {
    use super::*;
    use serde_json::json;

    fn catalog(model: &str) -> Value {
        json!({ "models": [{ "id": model }], "meta": { "remote": true, "refreshed_at": 1 } })
    }

    #[test]
    fn unchanged_directory_reuses_parsed_entry_and_changed_permissions_replace_it() {
        let mut rows = BTreeMap::new();
        update_catalog_row(&mut rows, 1, Some(("account".into(), catalog("old-model"))));
        let first = rows[&1].1.clone();
        update_catalog_row(&mut rows, 1, Some(("account".into(), catalog("old-model"))));
        assert!(Arc::ptr_eq(&first, &rows[&1].1));
        update_catalog_row(&mut rows, 1, Some(("account".into(), catalog("new-model"))));
        assert!(!Arc::ptr_eq(&first, &rows[&1].1));
        assert_eq!(rows[&1].1.list.models[0]["id"], "new-model");
    }

    #[test]
    fn unavailable_or_invalid_account_loses_cached_permission() {
        let mut rows = BTreeMap::new();
        update_catalog_row(&mut rows, 1, Some(("account".into(), catalog("model"))));
        update_catalog_row(&mut rows, 1, None);
        assert!(rows.is_empty());
        update_catalog_row(&mut rows, 1, Some(("account".into(), catalog("model"))));
        update_catalog_row(&mut rows, 1, Some(("account".into(), json!({"models": []}))));
        assert!(rows.is_empty());
    }

    #[test]
    fn concurrent_readers_share_rebuild_and_tracking_changes_reuse_parsed_catalog() {
        use crate::server::{core::account_store::AccountStore, db::test_temp::TempDb};
        let (db, _directory) = TempDb::open("cpu-catalog-concurrent");
        let store = AccountStore::with_db(Some(db.clone()));
        let mut account = json!({
            "id": "account", "provider": "trae", "enabled": true, "pluginSecret": {},
            "pluginState": { (KEY): { "value": catalog("model") } }
        });
        db.with(|conn| conn.execute(
            "INSERT INTO accounts(id,provider,priority,data) VALUES(?1,?2,0,?3)",
            rusqlite::params!["account", "trae", account.to_string()],
        )).unwrap().unwrap();
        let slot = ProviderSlot::default();
        let fixed_now = Instant::now();
        let barrier = std::sync::Barrier::new(8);
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8).map(|_| scope.spawn(|| {
                barrier.wait();
                snapshot_with_store_at("trae", &store, &slot, fixed_now, false).unwrap()
            })).collect();
            handles.into_iter().map(|thread| thread.join().unwrap()).collect::<Vec<_>>()
        });
        assert!(results.iter().all(|snapshot| Arc::ptr_eq(snapshot, &results[0])));
        assert_eq!(aggregate_snapshot(&results[0]).models[0]["id"], "model");

        // 仅无关跟踪状态变化：复用条目、accounts 映射和聚合缓存
        account["pluginState"]["plugin:route-catalog"] = json!({"revision": 2});
        db.with(|conn| conn.execute("UPDATE accounts SET data=?1", [account.to_string()])).unwrap().unwrap();
        let changed = snapshot_with_store_at("trae", &store, &slot, fixed_now, false).unwrap();
        assert!(Arc::ptr_eq(&results[0].accounts, &changed.accounts));
        assert!(Arc::ptr_eq(&results[0].accounts["account"], &changed.accounts["account"]));
        assert!(Arc::ptr_eq(&results[0].merged, &changed.merged));

        // 显式 force_check=true 在未变化时也复用既有缓存，不整表清空
        let forced = snapshot_with_store_at("trae", &store, &slot, fixed_now, true).unwrap();
        assert!(Arc::ptr_eq(&changed.accounts, &forced.accounts));
        assert!(Arc::ptr_eq(&changed.merged, &forced.merged));

        // 超过 TTL 后重新检查数据库（外写可感知）并刷新时间戳，内容未变仍复用聚合缓存
        let after_ttl = fixed_now + SNAPSHOT_TTL + Duration::from_millis(10);
        let refreshed = snapshot_with_store_at("trae", &store, &slot, after_ttl, false).unwrap();
        assert!(!Arc::ptr_eq(&forced, &refreshed));
        assert!(Arc::ptr_eq(&forced.accounts, &refreshed.accounts));
        assert!(Arc::ptr_eq(&forced.merged, &refreshed.merged));

        // 停用账号后立即移除权限并失效聚合缓存
        account["enabled"] = false.into();
        db.with(|conn| conn.execute("UPDATE accounts SET data=?1", [account.to_string()])).unwrap().unwrap();
        let disabled = snapshot_with_store_at("trae", &store, &slot, after_ttl, false).unwrap();
        assert!(disabled.accounts.is_empty());
        assert!(!Arc::ptr_eq(&refreshed.merged, &disabled.merged));
        assert!(aggregate_snapshot(&disabled).models.is_empty());
    }

    #[test]
    fn key_decode_error_fails_closed_without_poisoning_cache() {
        use crate::server::{core::account_store::AccountStore, db::test_temp::TempDb};
        let (db, _directory) = TempDb::open("cpu-catalog-key-recovery");
        let store = AccountStore::with_db(Some(db.clone()));
        let account = json!({
            "id": "account", "provider": "trae", "enabled": true, "pluginSecret": {},
            "pluginState": { (KEY): { "value": catalog("model") } }
        });
        db.with(|conn| conn.execute(
            "INSERT INTO accounts(rowid,id,provider,priority,data) VALUES(1,'account','trae',0,?1)",
            [account.to_string()],
        )).unwrap().unwrap();
        let slot = ProviderSlot::default();
        let now = Instant::now();
        let ok = snapshot_with_store_at("trae", &store, &slot, now, false).unwrap();
        assert!(ok.accounts.contains_key("account"));

        // 模拟密钥暂时不可解：本次返回不包含该账号且不固化缓存游标
        db.with(|conn| conn.execute("UPDATE accounts SET data='enc1:broken' WHERE rowid=1", [])).unwrap().unwrap();
        let broken = snapshot_with_store_at("trae", &store, &slot, now, false).unwrap();
        assert!(broken.accounts.is_empty());
        assert!(slot.state.read().unwrap().is_none());

        // 外部修复后（即便内部 revision 未变化）下次读取立即恢复
        let external = rusqlite::Connection::open(db.file()).unwrap();
        external.execute("UPDATE accounts SET data=?1 WHERE rowid=1", [account.to_string()]).unwrap();
        let recovered = snapshot_with_store_at("trae", &store, &slot, now, false).unwrap();
        assert!(recovered.accounts.contains_key("account"));
        assert!(slot.state.read().unwrap().is_some());
    }
}
