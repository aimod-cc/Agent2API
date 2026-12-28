use std::collections::{HashMap, HashSet};
use serde_json::{json, Value};
use crate::server::{config, core::{account_order, routing, routing_groups::{self, GroupProjection, RequestNeeds}}};

#[derive(Clone)]
pub(crate) struct RequestRouting {
    pub settings: config::RoutingSettings,
    pub profile: Option<config::RoutingProfile>,
    pub scope: String,
    pub captured_at: i64,
    pub group: Option<config::RoutingGroup>,
    pub group_projection: GroupProjection,
    positions: HashMap<String, usize>,
    account_id: Option<String>,
    allowed_accounts: Option<HashSet<String>>,
    require_account: bool,
    pub strict_vision: bool,
    vision_model: Option<String>,
    pub api_key_id: Option<String>,
    pub api_key_name: Option<String>,
}

impl RequestRouting {
    fn capture_with(model: &str, store: &crate::server::core::account_store::store::AccountStore,
        profiles: &config::RoutingProfiles, base: config::RoutingSettings) -> Self {
        let snapshot = store.routing_snapshot();
        let accounts: Vec<&Value> = snapshot.accounts.iter()
            .map(AsRef::as_ref)
            .filter(|account| crate::server::core::account_store::store_view::account_visible(routing::provider_of(account)))
            .collect();
        let now = crate::server::logging::now_ms();
        let sorting = account_order::sorting_for_routing(&accounts, now);
        let positions: HashMap<String, usize> = if let Some(profile) = profiles.model_profile(model) {
            crate::server::core::routing_scope::project_account_ids(&accounts, &sorting, profile)
                .into_iter()
                .enumerate()
                .map(|(index, id)| (id, index))
                .collect()
        } else {
            account_order::ordered_account_refs(&accounts, &sorting)
                .into_iter()
                .filter(|account| profiles.global.as_ref().map_or(true, |profile|
                    profile.includes_provider(routing::provider_of(account))
                        && !routing::account_id(account).is_some_and(|id| profile.excluded_accounts.iter().any(|excluded| excluded == id))))
                .enumerate()
                .filter_map(|(index, account)| routing::account_id(account).map(|id| (id.to_string(), index)))
                .collect()
        };
        Self { settings: profiles.settings_without_group(model, base), profile: profiles.effective(model).cloned(),
            scope: profiles.scope(model).to_string(), captured_at: now, group: None,
            account_id: None, allowed_accounts: None, require_account: false, strict_vision: false, vision_model: None,
            api_key_id: None, api_key_name: None,
            group_projection: Default::default(), positions }
    }

    pub fn capture_request(model: &str, store: &crate::server::core::account_store::store::AccountStore,
        body: &Value, scope: Option<&crate::server::core::key_scope::KeyScope>, ignore: bool) -> Result<Self, crate::server::errors::GatewayError> {
        Self::capture_request_with_vision(model, store, body, scope, ignore, None)
    }

    pub(super) fn capture_request_with_vision(model: &str, store: &crate::server::core::account_store::store::AccountStore,
        body: &Value, scope: Option<&crate::server::core::key_scope::KeyScope>, ignore: bool,
        vision: Option<&config::vision_compat::VisionSettings>) -> Result<Self, crate::server::errors::GatewayError> {
        let (profiles, base) = config::routing_snapshot();
        if !ignore && body.get("_wb_route_group_id").and_then(Value::as_str).is_some_and(|id|
            !profiles.group_for_model(model).is_some_and(|group| group.id == id)) {
            return Err(crate::server::errors::GatewayError::with_status(409, "路由组已删除或入口已变更，请重新发起请求；未回退其他路由"));
        }
        let mut routing = Self::capture_with(model, store, &profiles, base);
        routing.account_id = scope.and_then(|scope| scope.account_id()).map(str::to_string);
        routing.allowed_accounts = scope
            .map(|scope| scope.allowed_account_ids())
            .filter(|ids| !ids.is_empty())
            .map(|ids| ids.into_iter().collect());
        routing.require_account = scope.is_some_and(|scope| scope.requires_account());
        routing.api_key_id = scope.and_then(|scope| scope.key_id()).map(str::to_string);
        routing.api_key_name = scope.and_then(|scope| scope.key_name()).map(str::to_string);
        if let Some(id) = &routing.account_id {
            routing.positions.retain(|account, _| account == id);
        }
        if let Some(allowed) = &routing.allowed_accounts {
            routing.positions.retain(|account, _| allowed.contains(account));
        }
        if !ignore {
            if let Some(group) = profiles.group_for_model(model).cloned() {
                if !crate::server::core::key_scope::allows_routing_group(scope, &group.id, &group.model) {
                    return Err(crate::server::errors::GatewayError::with_status(404, "此路由组不在网关 Key 的绑定路由组或可用模型列表里").with_code("model_not_found"));
                }
                // 时段改道：命中 time_slots 时整组切换到 target_group 的成员池
                // （选路核心 base_order 不受影响，只换候选来源）。
                let group = profiles.active_group(&group);
                let snapshot = store.routing_snapshot();
                let accounts: Vec<_> = snapshot.accounts.iter().map(|account| account.as_ref().clone()).collect();
                routing.group_projection = routing_groups::project_with_vision_for_model(&group, &accounts, &RequestNeeds::from_body(body), scope, vision, Some(model));
                if let Some(continuation) = body.get("_wb_route_continue") {
                    routing.group_projection.accounts.retain(|account| {
                        continuation.get("candidateId").and_then(Value::as_str) == Some(routing_groups::attempt_key(account).as_str())
                            && continuation.get("accountId").and_then(Value::as_str) == routing::account_id(account)
                            && continuation.get("model").and_then(Value::as_str) == routing_groups::candidate_model(account)
                    });
                }
                routing.settings = group.settings(profiles.settings_for("", base));
                routing.profile = Some(group.profile());
                routing.scope = group.model.clone();
                routing.group = Some(group.clone());
            }
        }
        Ok(routing)
    }

    pub fn providers(&self, available: Vec<String>) -> Vec<String> {
        if let Some(group) = &self.group { return group.profile().providers; }
        let Some(profile) = &self.profile else { return available };
        let mut ordered = if self.scope.is_empty() { available.clone() } else { profile.providers.clone() };
        if profile.scope() == config::RoutingProviderScope::All {
            for id in &available { if !ordered.contains(id) { ordered.push(id.clone()); } }
        }
        ordered.retain(|id| available.contains(id) && profile.includes_provider(id));
        ordered
    }

    pub fn requires_account(&self) -> bool {
        self.require_account
    }

    pub fn restricts_accounts(&self) -> bool {
        self.require_account || self.account_id.is_some() || self.allowed_accounts.is_some()
    }

    pub fn account_id(&self) -> Option<&str> {
        self.account_id.as_deref()
    }

    pub fn accounts(&self, accounts: Vec<Value>) -> Vec<Value> {
        let accounts: Vec<_> = accounts
            .into_iter()
            .filter(|account| {
                self.account_id
                    .as_deref()
                    .is_none_or(|id| routing::account_id(account) == Some(id))
                    && self.allowed_accounts.as_ref().is_none_or(|allowed| {
                        routing::account_id(account).is_some_and(|id| allowed.contains(id))
                    })
            })
            .collect();
        if self.group.is_some() {
            return self.group_projection.accounts.iter().filter_map(|candidate| {
                let mut current = accounts.iter().find(|account| routing::account_id(account) == routing::account_id(candidate)
                    && routing::provider_of(account) == routing::provider_of(candidate))?.clone();
                for key in ["routingCandidateId", "routingMemberId", "routingModel", "routingPriority"] { current[key] = candidate[key].clone(); }
                Some(current)
            }).collect();
        }
        let mut accounts: Vec<_> = accounts.into_iter().filter(|account| routing::account_id(account)
            .is_some_and(|id| self.positions.contains_key(id))).collect();
        accounts.sort_by_key(|account| routing::account_id(account).and_then(|id| self.positions.get(id)).copied().unwrap_or(usize::MAX));
        for (index, account) in accounts.iter_mut().enumerate() {
            if let Some(object) = account.as_object_mut() {
                object.insert("routingPriority".to_string(), index.into());
                if let Some(model) = &self.vision_model { object.insert("routingModel".into(), model.clone().into()); }
            }
        }
        accounts
    }

    pub(super) fn for_vision_target(&self, store: &crate::server::core::account_store::AccountStore,
        provider: &str, model: &str, scope: Option<&crate::server::core::key_scope::KeyScope>,
        pinned: Option<&str>, candidate: Option<&str>, needs: Option<&RequestNeeds>) -> Result<Self, crate::server::errors::GatewayError> {
        use crate::server::errors::GatewayError;
        let mut next = self.clone();
        if let Some(current_group) = &self.group {
            let profiles = config::routing_profiles();
            if profiles.group_for_model(&current_group.model).is_none_or(|group| group.id != current_group.id) {
                return Err(GatewayError::with_status(409, "所选路由组已删除或入口已变更，图片兼容已停止"));
            }
        }
        next.strict_vision = true;
        next.vision_model = Some(model.to_string());
        if let Some(group) = &self.group {
            if let Some(needs) = needs {
                let snapshot = store.routing_snapshot();
                let accounts: Vec<_> = snapshot.accounts.iter().map(|account| account.as_ref().clone()).collect();
                next.group_projection = routing_groups::project(group, &accounts, needs, scope);
            }
            next.group_projection.accounts.retain(|account| routing::provider_of(account) == provider
                && routing_groups::candidate_model(account).is_some_and(|value| value.eq_ignore_ascii_case(model))
                && pinned.is_none_or(|id| routing::account_id(account) == Some(id))
                && candidate.is_none_or(|id| routing_groups::attempt_key(account) == id));
            if next.group_projection.accounts.is_empty() {
                return Err(GatewayError::with_status(403, "视觉目标不在所选路由组的参与成员内")
                    .with_code("vision_target_outside_route"));
            }
        } else {
            if !self.providers(vec![provider.to_string()]).contains(&provider.to_string()) {
                return Err(GatewayError::with_status(403, "视觉提供商未参与所选路由，请检查目标模型的路由配置")
                    .with_code("vision_target_outside_route"));
            }
            let snapshot = store.routing_snapshot();
            let provider_accounts: HashSet<&str> = snapshot
                .by_provider
                .get(provider)
                .into_iter()
                .flatten()
                .filter(|account| {
                    account.get("enabled").and_then(Value::as_bool) != Some(false)
                        && account.get("hasCredentials").and_then(Value::as_bool) == Some(true)
                })
                .filter_map(|account| routing::account_id(account.as_ref()))
                .collect();
            next.positions.retain(|id, _| {
                pinned.is_none_or(|pinned| pinned == id) && provider_accounts.contains(id.as_str())
            });
            if next.positions.is_empty() {
                return Err(GatewayError::with_status(503, "当前权限和目标路由内没有参与图片处理的账号")
                    .with_code("vision_target_unavailable"));
            }
        }
        Ok(next)
    }

    pub(super) fn cache_identity(&self) -> String {
        let mut accounts: Vec<_> = self.positions.iter().map(|(id, position)| (id, position)).collect();
        accounts.sort_by_key(|(id, _)| *id);
        let candidates: Vec<_> = self.group_projection.accounts.iter().map(|account| routing_groups::attempt_key(account)).collect();
        let mut allowed: Vec<&str> = self
            .allowed_accounts
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        allowed.sort_unstable();
        json!({ "scope": self.scope, "accounts": accounts, "group": self.group, "candidates": candidates,
            "account": self.account_id, "allowedAccounts": allowed, "requireAccount": self.require_account }).to_string()
    }

    pub fn json(&self) -> Value {
        json!({ "capturedAt": self.captured_at, "scope": self.scope,
            "strategy": self.settings.strategy.as_str(), "sticky": self.settings.sticky.as_str(),
            "priority": self.settings.priority.as_str(),
            "providerScope": self.profile.as_ref().map(|profile| profile.scope()).unwrap_or(config::RoutingProviderScope::All),
            "providerCount": self.profile.as_ref().map(|profile| profile.providers.len()),
            "accountCount": if self.group.is_some() { self.group_projection.accounts.len() } else { self.positions.len() },
            "groupId": self.group.as_ref().map(|group| &group.id), "groupName": self.group.as_ref().map(|group| &group.name),
            "members": self.group.as_ref().map(|group| group.members.iter().map(|member| {
                let account_count = if member.account_scope() == config::MemberAccountScope::All {
                    self.group_projection.accounts.iter()
                        .filter(|account| account.get("routingMemberId").and_then(Value::as_str) == Some(member.id.as_str()))
                        .count()
                } else {
                    member.accounts.len()
                };
                json!({
                    "id": member.id, "provider": member.provider, "model": member.model, "included": member.included,
                    "accountScope": member.account_scope(),
                    "accountCount": account_count,
                })
            }).collect::<Vec<_>>()) })
    }
}
