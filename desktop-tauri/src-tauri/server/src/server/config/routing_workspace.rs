pub(crate) mod global_accounts;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{RoutingProfile, RoutingProfiles, CONFIG, CONFIG_UPDATE_LOCK};
use crate::server::core::{account_order, account_store::store::AccountStore, routing, routing_scope};

pub fn revision(profile: Option<&RoutingProfile>, settings: super::RoutingSettings, customized: bool) -> String {
    let value = json!({
        "profile": profile,
        "strategy": settings.strategy.as_str(),
        "sticky": settings.sticky.as_str(),
        "priority": settings.priority.as_str(),
        "busyPolicy": settings.busy_policy.as_str(),
        "customized": customized,
    });
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

pub fn save_workspace(
    store: &AccountStore, model: &str, profile: Option<RoutingProfile>, expected: &str,
) -> Result<(), String> {
    let _update = CONFIG_UPDATE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // 模型目录可能回读账号状态，必须在获取账号锁前解析。
    let available = (!model.is_empty()).then(|| crate::server::core::providers::catalog::forwarding_providers(model));
    let guard = store.guard();
    let state = store.load(&guard);
    let visible: Vec<Value> = state.accounts.iter()
        .filter(|record| crate::server::core::account_store::store_view::account_visible(&record.provider()))
        .map(|record| store.public_account(record)).collect();
    let available = available.unwrap_or_else(|| routing_scope::available_providers(&visible));
    let mut next = super::current();
    if next.routing_profiles.group_for_id(model).is_some() { return Err("此模型 ID 已被自定义路由组占用".into()); }
    let current_settings = next.routing_profiles.settings_for(model, next.routing);
    if revision(
        next.routing_profiles.effective(model),
        current_settings,
        next.routing_profiles.model_profile(model).is_some(),
    ) != expected {
        return Err("路由配置已在其他位置修改，请刷新当前配置后重试；草稿未丢失".to_string());
    }
    let mut profiles: RoutingProfiles = (*next.routing_profiles).clone();
    if model.is_empty() && (profiles.global.as_ref().is_some_and(global_accounts::has_restrictions)
        || profile.as_ref().is_some_and(global_accounts::has_restrictions)) {
        return Err("全局默认已改为账号启停，请先转换旧版全局参与设置；模型独立路由仍可设置参与名单".into());
    }
    if !model.is_empty() && profile.is_some() && !profiles.models.contains_key(model) && profiles.models.len() >= super::routing_profiles::MAX_ROUTING_MODELS {
        return Err("模型独立配置数量已达上限".to_string());
    }
    let mut priorities = Vec::new();
    if model.is_empty() {
        let effective = routing_scope::materialize_profile_with(&visible, &available, model, &next.routing_profiles);
        if let Some(profile) = &profile {
            let sorting = account_order::sorting(&visible, crate::server::logging::now_ms());
            let mut groups = account_order::manual_groups(&visible);
            for (provider, members) in &mut groups {
                if let Some(order) = profile.account_order.get(provider) {
                    let changed = effective.account_order.get(provider) != Some(order);
                    if changed {
                        crate::server::core::routing_order::global_queue(&visible, profile, Some(provider))?;
                        let positions: HashMap<_, _> = order.iter().enumerate().map(|(index, id)| (id.as_str(), index)).collect();
                        members.sort_by_key(|account| routing::account_id(account).and_then(|id| positions.get(id)).copied().unwrap_or(usize::MAX));
                    }
                }
            }
            let positions: HashMap<_, _> = profile.providers.iter().enumerate().map(|(index, id)| (id.as_str(), index)).collect();
            let mut selected: Vec<_> = groups.iter().filter(|(id, _)| positions.contains_key(id.as_str())).cloned().collect();
            selected.sort_by_key(|(id, _)| positions.get(id.as_str()).copied().unwrap_or(usize::MAX));
            let mut replacement = selected.into_iter();
            for group in &mut groups { if positions.contains_key(group.0.as_str()) { if let Some(next) = replacement.next() { *group = next; } } }
            let mut ids = groups.into_iter().flat_map(|(_, members)| members.into_iter().filter_map(|account| routing::account_id(&account).map(str::to_string)));
            let visible_ids: std::collections::HashSet<_> = sorting.account_order.values().flatten().cloned().collect();
            let mut records: Vec<_> = state.accounts.iter().collect();
            records.sort_by_key(|record| record.order_key());
            priorities = records.into_iter().enumerate().map(|(index, record)| {
                (if visible_ids.contains(record.id()) { ids.next().unwrap_or_else(|| record.id().to_string()) } else { record.id().to_string() }, index as i64)
            }).collect();
        }
        let mut global = profile;
        if let Some(profile) = &mut global {
            if let Some(strategy) = profile.strategy.take() { next.routing.strategy = super::RouteStrategy::from_id(&strategy); next.raw.insert(super::KEY_ROUTING_STRATEGY.into(), strategy.into()); }
            if let Some(sticky) = profile.sticky.take() { next.routing.sticky = super::StickyMode::from_id(&sticky); next.raw.insert(super::KEY_ROUTING_STICKY.into(), sticky.into()); }
            if let Some(priority) = profile.priority.take() { next.routing.priority = super::RoutingPriority::from_id(&priority); next.raw.insert(super::KEY_ROUTING_PRIORITY.into(), priority.into()); }
            if let Some(busy_policy) = profile.busy_policy.take() { next.routing.busy_policy = super::RoutingBusyPolicy::from_id(&busy_policy); next.raw.insert(super::KEY_ROUTING_BUSY_POLICY.into(), busy_policy.into()); }
            profile.account_order.clear();
            profile.account_order_mode.clear();
        }
        profiles.global = global;
    } else if let Some(profile) = profile { profiles.models.insert(model.to_string(), profile); }
    else { profiles.models.remove(model); }
    let serialized = serde_json::to_value(&profiles).map_err(|error| error.to_string())?;
    next.raw.insert("routingProfiles".into(), serialized.clone());
    store.with_conn_mut(&guard, |conn| {
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO kv(key,value) VALUES('routingProfiles',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![serialized.to_string()])?;
        if model.is_empty() {
            for key in [super::KEY_ROUTING_STRATEGY, super::KEY_ROUTING_STICKY, super::KEY_ROUTING_PRIORITY, super::KEY_ROUTING_BUSY_POLICY] {
                if let Some(value) = next.raw.get(key) { tx.execute("INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![key, value.to_string()])?; }
            }
            crate::server::core::account_store::sql::apply_priorities(&tx, &priorities)?;
        }
        tx.commit()
    }).map_err(|error| error.to_string())?;
    next.routing_profiles = Arc::new(profiles);
    crate::server::core::providers::catalog::invalidate();
    *CONFIG.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(next);
    crate::server::core::providers::catalog::invalidate();
    drop(guard);
    crate::server::core::cloud_sync::auto_sync::notify_change();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::config::{RoutingProviderScope, RoutingSettings};

    #[test]
    fn revision_tracks_persisted_profile_without_runtime_projection() {
        let mut profiles = RoutingProfiles::default();
        let settings = RoutingSettings::default();
        let base_rev = revision(profiles.effective("gpt-4o"), settings, false);
        assert_eq!(base_rev.len(), 64);

        // 仅修改持久化配置时，revision 必须变化
        let mut model_profile = RoutingProfile {
            provider_scope: Some(RoutingProviderScope::All),
            providers: vec!["p1".into()],
            ..Default::default()
        };
        profiles.models.insert("gpt-4o".into(), model_profile.clone());
        let custom_rev = revision(profiles.effective("gpt-4o"), settings, true);
        assert_ne!(base_rev, custom_rev);

        // 模拟后台展开出的运行时视图变化（providers/account_order 改变），不影响持久化配置的 revision
        let accounts_before = vec![
            json!({ "id": "a1", "provider": "p1", "priority": 1 }),
            json!({ "id": "a2", "provider": "p1", "priority": 2 }),
        ];
        let accounts_after = vec![
            json!({ "id": "a2", "provider": "p1", "priority": 1 }),
            json!({ "id": "a1", "provider": "p1", "priority": 2 }),
        ];
        let eff_before = routing_scope::materialize_profile_with(
            &accounts_before, &["p1".into()], "gpt-4o", &profiles,
        );
        let eff_after = routing_scope::materialize_profile_with(
            &accounts_after, &["p1".into(), "p2".into()], "gpt-4o", &profiles,
        );
        assert_ne!(eff_before.providers, eff_after.providers);
        assert_ne!(eff_before.account_order, eff_after.account_order);
        assert_eq!(custom_rev, revision(profiles.effective("gpt-4o"), settings, true));

        // 真实修改手动配置（如禁用提供商）时，revision 必须变化
        model_profile.disabled_providers.push("p1".into());
        profiles.models.insert("gpt-4o".into(), model_profile);
        assert_ne!(custom_rev, revision(profiles.effective("gpt-4o"), settings, true));
    }
}

