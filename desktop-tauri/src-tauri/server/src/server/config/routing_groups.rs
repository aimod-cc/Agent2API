//! 自定义对话路由组。组是独立入口，成员直指提供商的模型，不借用模型映射。

use std::collections::{BTreeMap, HashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use super::{RoutingProfile, RoutingSettings};

pub const MAX_GROUPS: usize = 500;
pub const MAX_MEMBERS: usize = 256;
pub const MAX_MODEL_MATCHERS: usize = 64;
pub const MAX_TIME_SLOTS: usize = 8;

/// 时段改道：命中本机整点区间 `[from, to)`（可跨午夜）且星期匹配时，
/// 整个路由组改走 `target_group` 指向的另一条组。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimeSlot {
    /// 起始整点（含），0~23。与 `to` 不能相同。
    pub from: u8,
    /// 结束整点（不含），0~23。`from > to` 表示跨午夜（如 22→6）。
    pub to: u8,
    /// 生效的星期（0=日…6=六）；缺省 = 每天。
    #[serde(default)]
    pub days: Option<Vec<u8>>,
    /// 该时段改走的另一条路由组 id（不能指向自身）。
    pub target_group: String,
}

impl TimeSlot {
    /// 小时/星期是否命中本时段（跨午夜区间：`from > to` 时为 `hour >= from || hour < to`）。
    pub fn matches(&self, hour: u8, weekday: u8) -> bool {
        let in_day = self.days.as_deref().is_none_or(|days| days.contains(&weekday));
        if !in_day {
            return false;
        }
        if self.from == self.to {
            return false; // 配置校验已挡，防御性兜底
        }
        if self.from < self.to {
            hour >= self.from && hour < self.to
        } else {
            hour >= self.from || hour < self.to
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelMatchMode { Exact, Prefix, Suffix, Contains }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelMatcher {
    pub mode: ModelMatchMode,
    pub pattern: String,
}

impl ModelMatcher {
    pub fn score(&self, model: &str) -> Option<(u8, usize, u8)> {
        let pattern = self.pattern.to_ascii_lowercase();
        let model = model.trim().to_ascii_lowercase();
        let (matched, kind) = match self.mode {
            ModelMatchMode::Exact => (model == pattern, 4),
            ModelMatchMode::Prefix => (model.starts_with(&pattern), 3),
            ModelMatchMode::Suffix => (model.ends_with(&pattern), 2),
            ModelMatchMode::Contains => (model.contains(&pattern), 1),
        };
        (matched && !pattern.is_empty()).then_some((u8::from(self.mode == ModelMatchMode::Exact), pattern.chars().count(), kind))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberAccountScope { All, Selected }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingMember {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub included: bool,
    pub accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_scope: Option<MemberAccountScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_accounts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_order_mode: Option<super::AccountOrderMode>,
}

impl RoutingMember {
    pub fn account_scope(&self) -> MemberAccountScope {
        self.account_scope.unwrap_or(MemberAccountScope::Selected)
    }

    pub fn order_mode(&self) -> super::AccountOrderMode {
        self.account_order_mode.unwrap_or(super::AccountOrderMode::FollowGroup)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingGroup {
    pub id: String,
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matchers: Vec<ModelMatcher>,
    pub strategy: String,
    pub sticky: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    pub members: Vec<RoutingMember>,
    /// 时段改道规则（最多 8 条）；缺省 = 无时段改道，永远走本组。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_slots: Vec<TimeSlot>,
}

impl RoutingGroup {
    pub fn exact_aliases(&self) -> impl Iterator<Item = &str> {
        self.matchers
            .iter()
            .filter(|matcher| matcher.mode == ModelMatchMode::Exact)
            .map(|matcher| matcher.pattern.as_str())
    }

    pub fn settings(&self, mut base: RoutingSettings) -> RoutingSettings {
        base.strategy = super::RouteStrategy::from_id(&self.strategy);
        base.sticky = super::StickyMode::from_id(&self.sticky);
        if let Some(priority) = &self.priority {
            base.priority = super::RoutingPriority::from_id(priority);
        }
        base
    }

    pub fn profile(&self) -> RoutingProfile {
        let mut providers = Vec::new();
        for member in self.members.iter().filter(|member| member.included) {
            if !providers.contains(&member.provider) { providers.push(member.provider.clone()); }
        }
        RoutingProfile { provider_scope: Some(super::RoutingProviderScope::Selected), providers,
            strategy: Some(self.strategy.clone()), sticky: Some(self.sticky.clone()),
            priority: self.priority.clone(), ..Default::default() }
    }
}

pub fn revision(group: Option<&RoutingGroup>) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(&group).unwrap_or_default()))
}

pub fn validate(group: &RoutingGroup) -> Result<(), String> {
    fn identifier(value: &str) -> bool {
        !value.is_empty() && value.len() <= 128 && value.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
    }
    if !identifier(&group.id) || group.members.iter().any(|member| !identifier(&member.id)) {
        return Err("路由组或成员标识无效".into());
    }
    if group.name.trim().is_empty() || group.name.chars().count() > 64 || group.name.chars().any(char::is_control)
        || group.description.chars().count() > 500 {
        return Err("组名不能为空或超过 64 个字符，说明不能超过 500 个字符".into());
    }
    if group.model.is_empty() || super::normalize_routing_model(&group.model)? != group.model {
        return Err("对外模型 ID 不能为空，请去掉首尾空格并使用小写英文字母".into());
    }
    if let Some(owned_by) = group.owned_by.as_deref() {
        let trimmed = owned_by.trim();
        if trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
            return Err("归属厂商不能超过 64 个字符或包含控制字符".into());
        }
    }
    if group.matchers.len() > MAX_MODEL_MATCHERS {
        return Err(format!("一个路由组最多允许 {MAX_MODEL_MATCHERS} 条模型匹配规则"));
    }
    let mut matchers = HashSet::new();
    for matcher in &group.matchers {
        if matcher.pattern.is_empty() || super::normalize_routing_model(&matcher.pattern)? != matcher.pattern {
            return Err("匹配文本不能为空，请去掉首尾空格并使用小写英文字母".into());
        }
        if !matchers.insert((matcher.mode, &matcher.pattern)) {
            return Err("模型匹配规则重复，请删除重复项".into());
        }
    }
    super::validate_routing_profile(&group.profile())?;
    if group.members.len() > MAX_MEMBERS { return Err(format!("一个路由组最多允许 {MAX_MEMBERS} 个成员")); }
    let mut ids = HashSet::new();
    let mut pairs = HashSet::new();
    let mut count = 0;
    for member in &group.members {
        if !ids.insert(&member.id) || !pairs.insert((&member.provider, member.model.to_ascii_lowercase())) {
            return Err("同一提供商的同一模型不能重复加入，成员标识也不能重复".into());
        }
        if member.provider.is_empty() || member.provider.len() > 256 || member.provider.trim() != member.provider
            || member.provider.chars().any(char::is_control) || member.model.is_empty()
            || member.model.trim() != member.model || super::normalize_routing_model(&member.model).is_err() {
            return Err("成员的提供商或模型 ID 无效".into());
        }
        let unique: HashSet<_> = member.accounts.iter().collect();
        if unique.len() != member.accounts.len() || member.accounts.iter().any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control)) {
            return Err("成员的参与账号为空、重复或格式不正确".into());
        }
        let unique_excluded: HashSet<_> = member.excluded_accounts.iter().collect();
        if unique_excluded.len() != member.excluded_accounts.len()
            || member.excluded_accounts.iter().any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control))
        {
            return Err("成员的排除账号为空、重复或格式不正确".into());
        }
        count += member.accounts.len() + member.excluded_accounts.len();
    }
    if count > super::routing_profiles::MAX_ROUTING_ACCOUNTS { return Err("路由组的账号候选数量过多".into()); }
    validate_time_slots(group)?;
    Ok(())
}

/// 时段改道校验：`from != to`、`days` 每项 0..=6、`target_group` 合法且 ≠ 自身、
/// 同一组内时段不重叠（重叠即歧义，报错）。目标组是否存在由跨组校验
/// `validate_time_slot_targets` 负责（需要全量组表，单组 `validate` 拿不到）。
pub fn validate_time_slots(group: &RoutingGroup) -> Result<(), String> {
    if group.time_slots.len() > MAX_TIME_SLOTS {
        return Err(format!("一个路由组最多允许 {MAX_TIME_SLOTS} 条时段改道规则"));
    }
    for slot in &group.time_slots {
        if slot.from == slot.to {
            return Err("时段改道的起止整点不能相同".into());
        }
        if let Some(days) = &slot.days {
            if days.iter().any(|day| *day > 6) {
                return Err("时段改道的星期取值无效（应为 0=日…6=六）".into());
            }
        }
        if slot.target_group.is_empty()
            || slot.target_group.len() > 128
            || !slot.target_group.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
        {
            return Err("时段改道目标组标识无效".into());
        }
        if slot.target_group == group.id {
            return Err("时段改道目标组不能指向自身".into());
        }
    }
    // 同组时段两两不重叠（跨午夜区间按 0..24 循环展开成 [from, to) 后判交）
    for (i, left) in group.time_slots.iter().enumerate() {
        for right in group.time_slots.iter().skip(i + 1) {
            if slot_overlap(left, right) {
                return Err("同一路由组的时段改道区间重叠，请调整起止整点".into());
            }
        }
    }
    Ok(())
}

/// 跨组校验：每条时段改道的 `target_group` 必须真实存在于组表。
/// 在 `save` / `validate_matcher_conflicts` 同一路径上调用（那里拿得到全量 `groups`）。
pub fn validate_time_slot_targets(group: &RoutingGroup, groups: &BTreeMap<String, RoutingGroup>) -> Result<(), String> {
    for slot in &group.time_slots {
        if !groups.contains_key(&slot.target_group) {
            return Err(format!("时段改道目标组 {} 不存在", slot.target_group));
        }
    }
    Ok(())
}

/// 两个时段是否重叠：各自展开成「落在 [from, to) 内的小时集合」再判交。
/// 缺省 days = 每天；days 不同的两时段即使整点区间相交也不算重叠
/// （各自只在部分星期生效，语义上不冲突，保守放行）。
fn slot_overlap(left: &TimeSlot, right: &TimeSlot) -> bool {
    let days_conflict = match (left.days.as_deref(), right.days.as_deref()) {
        (None, None) => true,
        (Some(l), Some(r)) => l.iter().any(|d| r.contains(d)),
        _ => false,
    };
    if !days_conflict {
        return false;
    }
    (0..24u8).any(|hour| left.matches(hour, 0) && right.matches(hour, 0))
}

pub(crate) fn from_value(value: Option<&Value>) -> BTreeMap<String, RoutingGroup> {
    value.and_then(Value::as_object).into_iter().flatten().take(MAX_GROUPS).filter_map(|(id, raw)| {
        let group: RoutingGroup = serde_json::from_value(raw.clone()).ok()?;
        (group.id == *id && validate(&group).is_ok()).then(|| (id.clone(), group))
    }).collect()
}

pub(crate) fn validate_matcher_conflicts(group: &RoutingGroup, groups: &BTreeMap<String, RoutingGroup>) -> Result<(), String> {
    for known in groups.values().filter(|known| known.id != group.id) {
        if known.matchers.iter().any(|matcher| matcher.mode == ModelMatchMode::Exact && matcher.pattern.eq_ignore_ascii_case(&group.model))
            || group.matchers.iter().any(|matcher| matcher.mode == ModelMatchMode::Exact && matcher.pattern.eq_ignore_ascii_case(&known.model)) {
            return Err("精确别名与其他路由组的对外模型 ID 冲突".into());
        }
        if group.matchers.iter().any(|matcher| known.matchers.iter().any(|other|
            matcher.mode == other.mode && matcher.pattern.eq_ignore_ascii_case(&other.pattern))) {
            return Err("相同的模型匹配规则已被其他路由组使用".into());
        }
    }
    Ok(())
}

pub fn save(id: &str, group: Option<RoutingGroup>, expected: &str) -> Result<(), String> {
    if let Some(group) = &group {
        validate(group)?;
        if group.id != id { return Err("路由组标识不一致".into()); }
    }
    super::try_update_raw_field(super::KEY_ROUTING_PROFILES, |raw| {
        let mut raw_map = serde_json::Map::new();
        raw_map.insert(super::KEY_ROUTING_PROFILES.into(), raw.clone());
        let mut profiles = (*super::routing_profiles::from_raw(&raw_map)).clone();
        let old = profiles.groups.get(id);
        if revision(old) != expected { return Err("路由配置已在其他位置修改，请刷新后重试；草稿未丢失".to_string()); }
        if let Some(group) = &group {
            validate_matcher_conflicts(group, &profiles.groups)?;
            validate_time_slot_targets(group, &profiles.groups)?;
            if old.is_none() && profiles.groups.len() >= MAX_GROUPS { return Err("自定义路由组数量已达上限".into()); }
            if profiles.groups.values().any(|known| known.id != id && known.model.eq_ignore_ascii_case(&group.model))
                || profiles.models.contains_key(&group.model)
                || !crate::server::core::providers::catalog::providers_for_model(&group.model).is_empty()
                || crate::server::core::model_rules::shared().mappings.iter().any(|mapping| mapping.alias.eq_ignore_ascii_case(&group.model))
                || crate::server::core::custom_providers::list().iter().any(|provider| provider.get("mappings").and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.get("alias").and_then(Value::as_str).is_some_and(|alias| alias.eq_ignore_ascii_case(&group.model))))) {
                return Err("对外模型 ID 已被模型、映射或其他路由占用，请换一个名称".into());
            }
            for member in &group.members {
                if profiles.groups.values().any(|known| known.model.eq_ignore_ascii_case(&member.model)) || group.model.eq_ignore_ascii_case(&member.model) {
                    return Err("路由组不能包含自己或其他路由组".into());
                }
            }
            profiles.groups.insert(id.to_string(), group.clone());
        } else { profiles.groups.remove(id); }
        *raw = json!(profiles);
        Ok(())
    }, || "路由配置落盘失败，未应用本次修改".to_string())
}

#[cfg(test)]
mod model_match_tests {
    use super::*;

    fn group(matchers: Value) -> RoutingGroup {
        serde_json::from_value(json!({ "id": "flash", "name": "Flash", "model": "flash-auto",
            "strategy": "order", "sticky": "auto", "members": [], "matchers": matchers })).unwrap()
    }

    #[test]
    fn model_match_modes_respect_boundaries_and_case() {
        for (mode, yes, no) in [
            (ModelMatchMode::Exact, "DEEPSEEK-V4.1-FLASH", "deepseek-v4.1-flash-1017"),
            (ModelMatchMode::Prefix, "deepseek-v4.1-flash-1017", "vendor/deepseek-v4.1-flash"),
            (ModelMatchMode::Suffix, "vendor/deepseek-v4.1-flash", "deepseek-v4.1-flash-1017"),
            (ModelMatchMode::Contains, "vendor/deepseek-v4.1-flash-1017", "deepseek-v4.1-pro"),
        ] {
            let matcher = ModelMatcher { mode, pattern: "deepseek-v4.1-flash".into() };
            assert!(matcher.score(yes).is_some(), "{mode:?}");
            assert!(matcher.score(no).is_none(), "{mode:?}");
        }
    }

    #[test]
    fn model_match_rules_reject_empty_duplicate_and_oversized_values() {
        for matchers in [json!([{"mode":"contains","pattern":""}]),
            json!([{"mode":"exact","pattern":"x"},{"mode":"exact","pattern":"x"}]),
            json!([{"mode":"prefix","pattern":"deepseek\n"}]),
            json!([{"mode":"suffix","pattern":"x".repeat(257)}]),
            json!(vec![json!({"mode":"contains","pattern":"deepseek"}); MAX_MODEL_MATCHERS + 1])] {
            assert!(validate(&group(matchers)).is_err());
        }
        assert!(validate(&group(json!([{"mode":"contains","pattern":"deepseek-v4.1-flash"}]))).is_ok());
    }

    #[test]
    fn model_match_conflicts_do_not_silently_move_aliases_between_groups() {
        let known = group(json!([{"mode":"exact","pattern":"flash-alias"}]));
        let groups = BTreeMap::from([(known.id.clone(), known)]);
        let mut other = group(json!([{"mode":"exact","pattern":"flash-alias"}]));
        other.id = "other".into();
        other.model = "other-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.matchers[0].pattern = "flash-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.matchers.clear();
        other.model = "flash-alias".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_err());
        other.model = "other-auto".into();
        assert!(validate_matcher_conflicts(&other, &groups).is_ok());
    }

    #[test]
    fn model_match_legacy_groups_keep_their_revision() {
        let mut raw = json!({ "id": "flash", "name": "Flash", "model": "flash-auto", "description": "",
            "strategy": "order", "sticky": "auto", "members": [] });
        let legacy: RoutingGroup = serde_json::from_value(raw.clone()).unwrap();
        assert!(legacy.matchers.is_empty());
        assert!(serde_json::to_value(&legacy).unwrap().get("matchers").is_none());
        let original_revision = revision(Some(&legacy));
        raw["matchers"] = json!([]);
        assert_eq!(revision(Some(&serde_json::from_value(raw).unwrap())), original_revision);
    }

    #[test]
    fn member_account_scope_and_excluded_accounts_roundtrip_and_validate() {
        let valid: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": [],
                "accountScope": "all",
                "excludedAccounts": ["a1", "a2"]
            }]
        })).unwrap();
        assert_eq!(valid.members[0].account_scope(), MemberAccountScope::All);
        assert!(validate(&valid).is_ok());

        let dup_excluded: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": [],
                "accountScope": "all",
                "excludedAccounts": ["a1", "a1"]
            }]
        })).unwrap();
        assert!(validate(&dup_excluded).is_err());

        let legacy: RoutingGroup = serde_json::from_value(json!({
            "id": "flash",
            "name": "Flash",
            "model": "flash-auto",
            "strategy": "order",
            "sticky": "auto",
            "members": [{
                "id": "m1",
                "provider": "demo",
                "model": "demo-model",
                "included": true,
                "accounts": ["a1"]
            }]
        })).unwrap();
        assert_eq!(legacy.members[0].account_scope(), MemberAccountScope::Selected);
        assert!(legacy.members[0].excluded_accounts.is_empty());
        assert!(validate(&legacy).is_ok());
    }
}

#[cfg(test)]
mod time_slot_tests {
    use super::*;

    fn slot_group(id: &str, slots: Value) -> RoutingGroup {
        let mut group: RoutingGroup = serde_json::from_value(json!({
            "id": id, "name": id, "model": format!("{id}-auto"),
            "strategy": "order", "sticky": "auto", "members": []
        })).unwrap();
        group.time_slots = serde_json::from_value(slots).unwrap();
        group
    }

    fn in_slot(slot: &TimeSlot, hour: u8, weekday: u8) -> bool { slot.matches(hour, weekday) }

    #[test]
    fn time_slot_hits_and_misses() {
        // 命中时段改道：00–08 工作日；06:00 周一命中 → 目标组；09:00 未命中 → 本组
        let group = slot_group("a", json!([{ "from": 0, "to": 8, "days": [1, 2, 3, 4, 5], "targetGroup": "b" }]));
        let slot = &group.time_slots[0];
        assert!(in_slot(slot, 6, 1), "周一 06:00 应命中");
        assert!(!in_slot(slot, 9, 1), "周一 09:00 未命中");
        assert!(!in_slot(slot, 6, 0), "周日 06:00 未命中（days 不含 0）");
    }

    #[test]
    fn time_slot_crosses_midnight() {
        // 跨午夜：22→6；23:00 命中、07:00 未命中、周五(5)不在 days=[0,1,2,3,4] 未命中
        let group = slot_group("a", json!([{ "from": 22, "to": 6, "days": [0, 1, 2, 3, 4], "targetGroup": "b" }]));
        let slot = &group.time_slots[0];
        assert!(in_slot(slot, 23, 0), "周日 23:00 命中");
        assert!(in_slot(slot, 5, 0), "周日 05:00 命中（跨午夜尾部）");
        assert!(!in_slot(slot, 7, 0), "周日 07:00 未命中（超出 to=6）");
        assert!(!in_slot(slot, 23, 5), "周五 23:00 未命中（days 不含 5）");
    }

    #[test]
    fn time_slot_days_default_is_everyday() {
        // days 缺省 = 每天
        let group = slot_group("a", json!([{ "from": 0, "to": 4, "targetGroup": "b" }]));
        let slot = &group.time_slots[0];
        assert!(in_slot(slot, 2, 5), "周五 02:00 命中");
        assert!(in_slot(slot, 2, 0), "周日 02:00 命中");
        assert!(!in_slot(slot, 4, 5), "周五 04:00 未命中（to=4 不含）");
    }

    #[test]
    fn time_slot_validation_rules() {
        // from == to 报错
        let bad_eq = slot_group("a", json!([{ "from": 3, "to": 3, "targetGroup": "b" }]));
        assert!(validate(&bad_eq).is_err());
        // target 指向自身报错
        let bad_self = slot_group("a", json!([{ "from": 0, "to": 4, "targetGroup": "a" }]));
        assert!(validate(&bad_self).is_err());
        // days 超出范围报错
        let bad_day = slot_group("a", json!([{ "from": 0, "to": 4, "days": [7], "targetGroup": "b" }]));
        assert!(validate(&bad_day).is_err());
        // 时段重叠报错
        let bad_overlap = slot_group("a", json!([
            { "from": 0, "to": 8, "targetGroup": "b" },
            { "from": 6, "to": 12, "targetGroup": "c" }
        ]));
        assert!(validate(&bad_overlap).is_err(), "0–8 与 6–12 重叠应报错");
        // 合法配置通过
        let ok = slot_group("a", json!([
            { "from": 0, "to": 8, "targetGroup": "b" },
            { "from": 12, "to": 14, "targetGroup": "c" }
        ]));
        assert!(validate(&ok).is_ok(), "不重叠时段应通过");
    }

    #[test]
    fn time_slot_target_must_exist_cross_group() {
        // target_group 指向不存在的组报错
        let groups = BTreeMap::from([
            ("a".to_string(), slot_group("a", json!([{ "from": 0, "to": 4, "targetGroup": "missing" }])))
        ]);
        let group = &groups["a"];
        assert!(validate_time_slot_targets(group, &groups).is_err());
        // 指向存在的组通过：a 的时段改道目标 = b，组表里有 b
        let groups2 = BTreeMap::from([
            ("a".to_string(), slot_group("a", json!([{ "from": 0, "to": 4, "targetGroup": "b" }]))),
            ("b".to_string(), slot_group("b", json!([]))),
        ]);
        let group2 = &groups2["a"];
        assert!(validate_time_slot_targets(group2, &groups2).is_ok());
    }
}
