use serde_json::{json, Value};

use crate::server::config::error_policy::{CooldownMode, CooldownScope, ErrorKind, ErrorRule};
use crate::server::logging;

use super::{sql, state::StoredAccount, store::AccountStore, store_util::truncate_chars};

const PROVIDER_STATE: &str = "routingProviderCooldowns";
const DEFAULT_RETAIN_MS: i64 = 1_800_000;
const BALANCE_RETAIN_MS: i64 = 21_600_000;
/// 上游**明确给的**恢复时刻的宽松上限：与 `store_admin` 的 `RATE_LIMIT_GIVEN_MAX_MS`、
/// `sql::stream_limits` 同一口径（8 天）。它只约束上游值，规则自己的兜底另有更低的上限。
const UPSTREAM_RESET_MAX_MS: i64 = 8 * 86_400_000;

fn retain_window_ms(entry: &Value) -> i64 {
    if entry.get("kind").and_then(Value::as_str) == Some("balance") {
        BALANCE_RETAIN_MS
    } else {
        DEFAULT_RETAIN_MS
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BalanceCooldownReconcile {
    Unchanged,
    BaselineUpdated(f64),
    Cleared {
        from: Option<f64>,
        to: Option<f64>,
        unlimited: bool,
    },
}

/// 余额查询成功后，核对账号级「余额不足暂停」标记：
/// - 余额转为无上限，或读数较基线明显回升（且大于 0）→ 自动解除暂停；
/// - 读数低于基线（旧缓存追平为真实低余额 / 0）或此前无基线 → 更新基线水位，保持暂停，
///   以便后续充值 / 签到回升时立即识别并自愈；
/// - 读数与基线持平（例如上游接口持续返回偏高旧数）→ 保持暂停，避免每分钟反复解封撞 402。
pub(crate) fn reconcile_balance_cooldown(
    record: &mut StoredAccount,
    remaining: Option<f64>,
    unlimited: bool,
    now: i64,
) -> BalanceCooldownReconcile {
    let Some(mut limits) = record
        .get("routingCooldowns")
        .filter(|value| value.is_object())
        .cloned()
    else {
        return BalanceCooldownReconcile::Unchanged;
    };
    let Some(entry) = limits.get("@account") else {
        return BalanceCooldownReconcile::Unchanged;
    };
    if entry.get("kind").and_then(Value::as_str) != Some("balance") {
        return BalanceCooldownReconcile::Unchanged;
    }
    let reset_at = entry
        .get("resetAt")
        .and_then(|value| value.as_i64().or_else(|| value.as_f64().filter(|v| v.is_finite()).map(|v| v as i64)))
        .unwrap_or(0);
    if reset_at <= now {
        return BalanceCooldownReconcile::Unchanged;
    }
    let baseline = entry
        .get("balanceBaseline")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite());

    const EPS: f64 = 1e-6;
    if unlimited {
        if let Some(object) = limits.as_object_mut() {
            object.remove("@account");
            if object.is_empty() {
                record.remove("routingCooldowns");
            } else {
                record.set("routingCooldowns", limits);
            }
        }
        record.set_updated_at(now);
        return BalanceCooldownReconcile::Cleared {
            from: baseline,
            to: None,
            unlimited: true,
        };
    }

    let Some(value) = remaining.filter(|value| value.is_finite()) else {
        return BalanceCooldownReconcile::Unchanged;
    };
    match baseline {
        Some(base) if value > base + EPS && value > 0.0 => {
            if let Some(object) = limits.as_object_mut() {
                object.remove("@account");
                if object.is_empty() {
                    record.remove("routingCooldowns");
                } else {
                    record.set("routingCooldowns", limits);
                }
            }
            record.set_updated_at(now);
            BalanceCooldownReconcile::Cleared {
                from: Some(base),
                to: Some(value),
                unlimited: false,
            }
        }
        Some(base) if value < base - EPS => {
            if let Some(target) = limits.get_mut("@account").and_then(Value::as_object_mut) {
                target.insert("balanceBaseline".to_string(), json!(value));
            }
            record.set("routingCooldowns", limits);
            record.set_updated_at(now);
            BalanceCooldownReconcile::BaselineUpdated(value)
        }
        None => {
            if let Some(target) = limits.get_mut("@account").and_then(Value::as_object_mut) {
                target.insert("balanceBaseline".to_string(), json!(value));
            }
            record.set("routingCooldowns", limits);
            record.set_updated_at(now);
            BalanceCooldownReconcile::BaselineUpdated(value)
        }
        _ => BalanceCooldownReconcile::Unchanged,
    }
}

/// 一次加载整份提供商共享冷却映射，供批量列表装饰和限流判定复用，避免按账号逐条查库。
pub(crate) struct PolicyCooldownState {
    providers: Value,
}

impl PolicyCooldownState {
    pub(crate) fn cooldown_for(&self, provider: &str, model: &str, now: i64) -> Option<Value> {
        pick_policy_cooldown(&self.providers, provider, model, now)
    }
}

fn pick_policy_cooldown(state: &Value, provider: &str, model: &str, now: i64) -> Option<Value> {
    let limits = state.get(provider)?;
    [limits.get(model), limits.get("@provider")]
        .into_iter()
        .flatten()
        .filter(|entry| entry["resetAt"].as_i64().is_some_and(|at| at > now))
        .max_by_key(|entry| entry["resetAt"].as_i64().unwrap_or(0))
        .cloned()
}

/// [`AccountStore::clear_policy_cooldown`] 清掉并落盘成功的冷却，按范围分开。
/// 三个字段对应它清的三个键：账号自己的 `@account`、本家对这个模型的共享条目、
/// 本家全部模型的 `@provider` —— 恢复事件要说清解除的是哪一层。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClearedCooldown {
    pub account: bool,
    pub model: bool,
    pub provider: bool,
}

impl AccountStore {
    pub(crate) fn mark_policy_cooldown(&self, account_id: &str, model: &str, scope: CooldownScope,
        status: i32, code: Option<i64>, reset_at: Option<i64>, message: &str, rule: &ErrorRule, floor_ms: u64) -> Option<Value> {
        self.mark_policy_cooldown_with_baseline(account_id, model, scope, status, code, reset_at, message, rule, floor_ms, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mark_policy_cooldown_with_baseline(&self, account_id: &str, model: &str, scope: CooldownScope,
        status: i32, code: Option<i64>, reset_at: Option<i64>, message: &str, rule: &ErrorRule, floor_ms: u64,
        balance_baseline: Option<f64>) -> Option<Value> {
        let guard = self.guard();
        let mut record = self.record_by_id(&guard, account_id)?;
        let now = logging::now_ms();
        let provider = record.provider().to_string();
        let (key, previous) = match scope {
            CooldownScope::Provider => ("@provider".to_string(), self.with_conn(&guard, |conn| load_providers(conn)).ok()
                .and_then(|state| state.get(&provider).and_then(|models| models.get("@provider")).cloned())),
            CooldownScope::Account => ("@account".into(), record.get("routingCooldowns").and_then(|limits| limits.get("@account")).cloned()),
            _ => (model.to_string(), record.get("rateLimits").and_then(|limits| limits.get(model)).cloned()),
        };
        let mut entry = cooldown_entry(previous.as_ref(), status, code, reset_at, message, rule, scope, floor_ms, now);
        if rule.kind == ErrorKind::Balance && scope == CooldownScope::Account {
            let prev_baseline = previous
                .as_ref()
                .filter(|item| item.get("kind").and_then(Value::as_str) == Some("balance"))
                .and_then(|item| item.get("balanceBaseline"))
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite());
            let baseline = match (prev_baseline, balance_baseline.filter(|value| value.is_finite())) {
                (Some(prev), Some(curr)) => Some(prev.min(curr)),
                (None, Some(curr)) => Some(curr),
                (Some(prev), None) => Some(prev),
                (None, None) => None,
            };
            if let (Some(value), Some(object)) = (baseline, entry.as_object_mut()) {
                object.insert("balanceBaseline".to_string(), json!(value));
            }
        }
        let saved = match scope {
            CooldownScope::Provider => self.with_conn(&guard, |conn| {
                let mut state = load_providers(conn)?;
                if let Some(providers) = state.as_object_mut() {
                    providers.retain(|_, limits| {
                        if let Some(models) = limits.as_object_mut() {
                            models.retain(|_, entry| entry["resetAt"].as_i64().is_some_and(|at| at.saturating_add(retain_window_ms(entry)) > now));
                            !models.is_empty()
                        } else { false }
                    });
                }
                if !state.is_object() { state = json!({}); }
                if !state[&provider].is_object() { state[&provider] = json!({}); }
                state[&provider][&key] = entry.clone();
                save_providers(conn, &state)
            }).is_ok(),
            _ => {
                let field = if scope == CooldownScope::Account { "routingCooldowns" } else { "rateLimits" };
                let mut limits = record.get(field).filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
                if let Some(object) = limits.as_object_mut() {
                    object.retain(|_, entry| entry["resetAt"].as_i64().or_else(|| entry["resetAt"].as_f64().filter(|value| value.is_finite()).map(|value| value as i64))
                        .is_some_and(|at| at.saturating_add(retain_window_ms(entry)) > now));
                    if object.len() >= 1024 && !object.contains_key(&key) { return None; }
                }
                limits[&key] = entry.clone(); record.set(field, limits); record.set_updated_at(now);
                self.with_conn(&guard, |conn| sql::update_in_place(conn, &record)).is_ok()
            }
        };
        saved.then_some(entry)
    }

    pub(crate) fn policy_cooldown_snapshot(&self) -> PolicyCooldownState {
        let guard = self.guard();
        let providers = self
            .with_conn(&guard, |conn| load_providers(conn))
            .ok()
            .unwrap_or_else(|| json!({}));
        PolicyCooldownState { providers }
    }

    pub(crate) fn policy_cooldown_for(&self, provider: &str, model: &str) -> Option<Value> {
        let guard = self.guard();
        self.with_conn(&guard, |conn| load_providers(conn))
            .ok()
            .and_then(|state| pick_policy_cooldown(&state, provider, model, logging::now_ms()))
    }

    pub(crate) fn clear_provider_policy_cooldowns(&self, account_id: &str) -> Result<usize, String> {
        let guard = self.guard();
        let record = self.record_by_id(&guard, account_id).ok_or_else(|| "账号不存在".to_string())?;
        let provider = record.provider().to_string();
        self.with_conn(&guard, |conn| {
            let mut state = load_providers(conn)?;
            let removed = state.as_object_mut().and_then(|object| object.remove(&provider));
            let count = removed.as_ref().and_then(Value::as_object).map_or(0, |entries| entries.len());
            if removed.is_some() { save_providers(conn, &state)?; }
            Ok(count)
        }).map_err(|_| "提供商共享冷却清除失败".to_string())
    }

    /// 清掉这个账号的账号级冷却，以及本家作用于该模型的共享冷却。
    ///
    /// 返回**落盘成功**的清除结果（按范围分开；写库失败的范围按未解除报）：
    /// 转发成功路径靠它发恢复事件，冷却还在就不能说已解除。共享条目只报仍在生效的；
    /// 账号级条目清掉了就报，与改动前一致。
    pub(crate) fn clear_policy_cooldown(&self, account_id: &str, model: &str) -> ClearedCooldown {
        let guard = self.guard();
        let Some(mut record) = self.record_by_id(&guard, account_id) else { return ClearedCooldown::default() };
        let now = logging::now_ms();
        let mut cleared_account = false;
        if let Some(mut limits) = record.get("routingCooldowns").filter(|value| value.is_object()).cloned() {
            if let Some(object) = limits.as_object_mut() {
                if object.remove("@account").is_some() {
                    cleared_account = true;
                }
                object.retain(|_, entry| entry["resetAt"].as_i64().is_some_and(|at| at > now));
            }
            if record.get("routingCooldowns") != Some(&limits) {
                if limits.as_object().is_some_and(|object| object.is_empty()) {
                    record.remove("routingCooldowns");
                } else {
                    record.set("routingCooldowns", limits);
                }
                record.set_updated_at(now);
                // 写库失败时条目还在：不算解除
                cleared_account &= self.with_conn(&guard, |conn| sql::update_in_place(conn, &record)).is_ok();
            }
        }
        let provider = record.provider().to_string();
        // 结果由写库这一步给出：任何一步出错都按未解除报
        let cleared_shared = self.with_conn(&guard, |conn| {
            let mut state = load_providers(conn)?;
            let before = state.clone();
            let mut cleared = ClearedCooldown::default();
            if let Some(object) = state.get_mut(&provider).and_then(Value::as_object_mut) {
                // 这家提供商的这个模型刚请求成功：作用于它的共享冷却已被证伪，未到期也一并解除
                let in_effect = |entry: &Value| entry["resetAt"].as_i64().is_some_and(|at| at > now);
                cleared.model = object.remove(model).is_some_and(|entry| in_effect(&entry));
                cleared.provider = object.remove("@provider").is_some_and(|entry| in_effect(&entry));
                if object.is_empty() { state.as_object_mut().map(|object| object.remove(&provider)); }
            }
            if state != before { save_providers(conn, &state)?; }
            Ok(cleared)
        }).unwrap_or_default();
        ClearedCooldown { account: cleared_account, ..cleared_shared }
    }
}

pub(crate) fn cooldown_entry(previous: Option<&Value>, status: i32, code: Option<i64>, reset_at: Option<i64>,
    message: &str, rule: &ErrorRule, scope: CooldownScope, floor_ms: u64, now: i64) -> Value {
    // 上游给的恢复时刻最多只认到 8 天后；旧条目里超出上限的值在「只延不缩」合并时同样按上限计
    let cap = now.saturating_add(UPSTREAM_RESET_MAX_MS);
    let previous_at = previous.and_then(|entry| entry["resetAt"].as_i64()
        .or_else(|| entry["resetAt"].as_f64().filter(|value| value.is_finite()).map(|value| value as i64))).unwrap_or(0).min(cap);
    let guessed_before = previous.and_then(|entry| entry["guessed"].as_bool()).unwrap_or(false);
    let escalation_window = if rule.kind == ErrorKind::Balance { BALANCE_RETAIN_MS } else { DEFAULT_RETAIN_MS };
    let strikes = if now.saturating_sub(previous_at) <= escalation_window {
        previous.and_then(|entry| entry["strikes"].as_u64()).unwrap_or(0).saturating_add(1)
    } else { 1 };
    let given = reset_at.filter(|at| *at > now && *at <= (1_i64 << 53) - 1 && chrono::DateTime::from_timestamp_millis(*at).is_some())
        .map(|at| at.min(cap));
    let delay = if rule.exponential { rule.fallback_seconds.saturating_mul(1u64 << strikes.saturating_sub(1).min(30)).min(rule.fallback_cap_seconds) }
        else { rule.fallback_seconds };
    let floor = now.saturating_add(floor_ms.min(i64::MAX as u64) as i64);
    let fallback = now.saturating_add(delay.saturating_mul(1000).min(i64::MAX as u64) as i64).max(floor);
    let fresh = match given {
        Some(at) if rule.cooldown == CooldownMode::Fixed => at.max(fallback),
        Some(at) => at.max(floor),
        None => fallback,
    };
    let until = if given.is_some() && guessed_before { fresh } else { fresh.max(previous_at) };
    let previous_kept = !(given.is_some() && guessed_before) && previous_at > fresh;
    let guessed = if previous_kept { guessed_before } else { given.is_none() || given.is_some_and(|at| fresh > at) };
    json!({ "status": status, "code": code, "resetAt": until, "message": truncate_chars(message, 300),
        "at": now, "strikes": strikes, "guessed": guessed, "kind": rule.kind, "ruleId": rule.id,
        "scope": scope, "timeSource": if guessed { "fallback" } else { "upstream" } })
}

fn load_providers(conn: &rusqlite::Connection) -> rusqlite::Result<Value> {
    use rusqlite::OptionalExtension;
    let value: Option<String> = conn.query_row("SELECT value FROM kv WHERE key = ?1", [PROVIDER_STATE], |row| row.get(0)).optional()?;
    Ok(value.and_then(|value| serde_json::from_str(&value).ok()).filter(Value::is_object).unwrap_or_else(|| json!({})))
}

fn save_providers(conn: &rusqlite::Connection, value: &Value) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO kv(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        rusqlite::params![PROVIDER_STATE, value.to_string()])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account_with_balance_pause(baseline: Option<f64>, reset_at: i64) -> StoredAccount {
        let mut entry = json!({
            "status": 402,
            "resetAt": reset_at,
            "kind": "balance",
            "scope": "account",
            "message": "积分余额不足"
        });
        if let Some(value) = baseline {
            entry["balanceBaseline"] = json!(value);
        }
        StoredAccount::from_value(json!({
            "id": "acc-1",
            "provider": "loomy",
            "enabled": true,
            "routingCooldowns": { "@account": entry }
        })).expect("stored account")
    }

    #[test]
    fn watermark_keeps_pause_when_inflated_reading_is_unchanged_and_clears_on_increase() {
        let now = 1_000_000;
        let mut record = account_with_balance_pause(Some(120.0), now + 600_000);
        // 上游持续返回偏高的 120：不能误解封
        assert_eq!(reconcile_balance_cooldown(&mut record, Some(120.0), false, now), BalanceCooldownReconcile::Unchanged);
        assert!(record.get("routingCooldowns").and_then(|v| v.get("@account")).is_some());

        // 追平为真实 0：下调基线到 0，继续暂停
        assert_eq!(reconcile_balance_cooldown(&mut record, Some(0.0), false, now + 1000), BalanceCooldownReconcile::BaselineUpdated(0.0));
        assert_eq!(record.get("routingCooldowns").and_then(|v| v.pointer("/@account/balanceBaseline")).and_then(Value::as_f64), Some(0.0));

        // 充值 / 签到回升到 25：立刻自动解除暂停
        assert_eq!(
            reconcile_balance_cooldown(&mut record, Some(25.0), false, now + 2000),
            BalanceCooldownReconcile::Cleared { from: Some(0.0), to: Some(25.0), unlimited: false }
        );
        assert!(record.get("routingCooldowns").is_none());
    }

    #[test]
    fn watermark_records_first_reading_when_baseline_was_missing() {
        let now = 1_000_000;
        let mut record = account_with_balance_pause(None, now + 600_000);
        assert_eq!(reconcile_balance_cooldown(&mut record, Some(80.0), false, now), BalanceCooldownReconcile::BaselineUpdated(80.0));
        assert_eq!(reconcile_balance_cooldown(&mut record, Some(80.0), false, now + 1000), BalanceCooldownReconcile::Unchanged);
        assert_eq!(
            reconcile_balance_cooldown(&mut record, Some(180.0), false, now + 2000),
            BalanceCooldownReconcile::Cleared { from: Some(80.0), to: Some(180.0), unlimited: false }
        );
    }

    fn rate_limit_rule() -> ErrorRule {
        crate::server::config::error_policy::default_rules()
            .into_iter()
            .find(|rule| rule.kind == ErrorKind::RateLimit)
            .expect("默认规则含请求限流")
    }

    /// 临时库 + 一条 workbuddy 账号：返回 (库守卫, 存储, 账号 id)。守卫要持有到用例结束。
    fn temp_store(uid: &str) -> (crate::server::db::test_temp::TempDb, AccountStore, String) {
        let (db, guard) = crate::server::db::test_temp::TempDb::open("policy-cooldowns");
        let store = AccountStore::with_db(Some(db));
        let id = store
            .add_account(&json!({ "auth": { "accessToken": "at" }, "account": { "uid": uid } }), None, None)
            .expect("临时账号应当能建起来")["id"]
            .as_str()
            .expect("公开形态应带 id")
            .to_string();
        (guard, store, id)
    }

    #[test]
    fn cooldown_cap_upstream_reset_beyond_eight_days_is_clamped() {
        let now = 1_700_000_000_000;
        let rule = rate_limit_rule();
        let entry = cooldown_entry(None, 429, None, Some(now + 9 * 86_400_000), "限流", &rule, CooldownScope::Model, 0, now);
        assert_eq!(entry["resetAt"].as_i64(), Some(now + 8 * 86_400_000));
    }

    #[test]
    fn cooldown_cap_upstream_reset_within_eight_days_is_kept() {
        let now = 1_700_000_000_000;
        let rule = rate_limit_rule();
        let entry = cooldown_entry(None, 429, None, Some(now + 8 * 86_400_000), "限流", &rule, CooldownScope::Model, 0, now);
        assert_eq!(entry["resetAt"].as_i64(), Some(now + 8 * 86_400_000));
        assert_eq!(entry["timeSource"], json!("upstream"));
    }

    #[test]
    fn cooldown_cap_previous_reset_beyond_eight_days_is_not_carried_forward() {
        let now = 1_700_000_000_000;
        let rule = rate_limit_rule();
        // 旧版本落库的超长条目：新一次失败合并时不得再按「只延不缩」沿用
        let previous = json!({ "resetAt": now + 400 * 86_400_000, "at": now - 60_000, "strikes": 1, "guessed": false });
        let entry = cooldown_entry(Some(&previous), 429, None, Some(now + 60_000), "限流", &rule, CooldownScope::Model, 0, now);
        let reset_at = entry["resetAt"].as_i64().expect("条目带 resetAt");
        assert!(reset_at <= now + 8 * 86_400_000, "合并后的冷却仍超过 8 天：{reset_at}");
    }

    #[test]
    fn cooldown_cap_success_clears_provider_cooldown_still_in_effect() {
        use crate::server::core::providers::DEFAULT_PROVIDER_ID;
        let (_guard, store, id) = temp_store("cap-clear");
        let rule = rate_limit_rule();
        store.mark_policy_cooldown(&id, "m-cap", CooldownScope::Provider, 429, None, Some(logging::now_ms() + 3_600_000),
            "限流", &rule, 0).expect("提供商级冷却应当写入");
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_some());
        store.clear_policy_cooldown(&id, "m-cap");
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_none(), "请求成功后仍在生效的提供商级冷却应当解除");
    }

    #[test]
    fn cooldown_cap_success_keeps_other_providers_cooldown() {
        let (_guard, store, id) = temp_store("cap-own");
        let other = store
            .add_account(&json!({ "auth": { "accessToken": "at" }, "account": { "uid": "cap-other" } }), None, Some("workbuddy-intl"))
            .expect("临时账号应当能建起来")["id"]
            .as_str()
            .expect("公开形态应带 id")
            .to_string();
        let rule = rate_limit_rule();
        store.mark_policy_cooldown(&other, "m-cap", CooldownScope::Provider, 429, None, Some(logging::now_ms() + 3_600_000),
            "限流", &rule, 0).expect("提供商级冷却应当写入");
        // 一家账号的成功清理只动自己那家的共享冷却
        store.clear_policy_cooldown(&id, "m-cap");
        assert!(store.policy_cooldown_for("workbuddy-intl", "m-cap").is_some(), "别家的提供商级冷却不应被解除");
    }

    /// 只解除了提供商级冷却（账号自己没有 `@account` 条目）时也要如实报告：
    /// 转发成功路径靠它发恢复事件，否则这次恢复是静默的。
    #[test]
    fn cooldown_cap_success_clearing_only_provider_cooldown_reports_recovery() {
        use crate::server::core::providers::DEFAULT_PROVIDER_ID;
        let (_guard, store, id) = temp_store("cap-report");
        let rule = rate_limit_rule();
        store.mark_policy_cooldown(&id, "m-cap", CooldownScope::Provider, 429, None, Some(logging::now_ms() + 3_600_000),
            "限流", &rule, 0).expect("提供商级冷却应当写入");
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_some());
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { provider: true, ..ClearedCooldown::default() },
            "解除了仍在生效的提供商级冷却，应当按范围如实报告"
        );
        // 已经清干净了：再来一次没有东西可解除
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown::default(),
            "没有解除任何生效中的冷却时不应报告"
        );
    }

    /// 清掉的三个键各报各的：恢复事件据此分条，不把「这一家共享的冷却被解除」
    /// 说成「这个账号恢复了」。
    #[test]
    fn cooldown_cap_success_reports_each_cleared_scope_separately() {
        use crate::server::core::providers::DEFAULT_PROVIDER_ID;
        let (_guard, store, id) = temp_store("cap-scopes");
        let rule = rate_limit_rule();
        let reset_at = logging::now_ms() + 3_600_000;

        // 账号自己的账号级冷却
        store.mark_policy_cooldown(&id, "m-cap", CooldownScope::Account, 429, None, Some(reset_at), "限流", &rule, 0)
            .expect("账号级冷却应当写入");
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { account: true, ..ClearedCooldown::default() }
        );

        // 整家的共享冷却
        store.mark_policy_cooldown(&id, "m-cap", CooldownScope::Provider, 429, None, Some(reset_at), "限流", &rule, 0)
            .expect("提供商级冷却应当写入");
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { provider: true, ..ClearedCooldown::default() }
        );

        // 本家只对这个模型的共享条目（旧数据 / 导入才有的形状，现在没有写入路径）：直接落库
        {
            let guard = store.guard();
            store.with_conn(&guard, |conn| {
                let mut state = load_providers(conn)?;
                state[DEFAULT_PROVIDER_ID] = json!({ "m-cap": { "resetAt": reset_at } });
                save_providers(conn, &state)
            }).expect("共享条目应当写入");
        }
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_some());
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { model: true, ..ClearedCooldown::default() }
        );

        // 账号级与整家的同时生效：各报各的
        for scope in [CooldownScope::Account, CooldownScope::Provider] {
            store.mark_policy_cooldown(&id, "m-cap", scope, 429, None, Some(reset_at), "限流", &rule, 0)
                .expect("冷却应当写入");
        }
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { account: true, model: false, provider: true }
        );
    }

    /// 写库失败时冷却还在，不能报「已解除」：恢复事件的依据必须是落盘成功的结果。
    #[test]
    fn cooldown_cap_success_reports_nothing_when_the_write_fails() {
        use crate::server::core::providers::DEFAULT_PROVIDER_ID;
        let (db, _guard) = crate::server::db::test_temp::TempDb::open("policy-cooldowns");
        // 同一个底层连接的句柄：待会儿用它把连接切成只读
        let handle = db.clone();
        let store = AccountStore::with_db(Some(db));
        let id = store
            .add_account(&json!({ "auth": { "accessToken": "at" }, "account": { "uid": "cap-readonly" } }), None, None)
            .expect("临时账号应当能建起来")["id"]
            .as_str()
            .expect("公开形态应带 id")
            .to_string();
        let rule = rate_limit_rule();
        let reset_at = logging::now_ms() + 3_600_000;
        for scope in [CooldownScope::Account, CooldownScope::Provider] {
            store.mark_policy_cooldown(&id, "m-cap", scope, 429, None, Some(reset_at), "限流", &rule, 0)
                .expect("冷却应当写入");
        }

        // 之后的写库一律失败，读不受影响
        handle.with(|conn| conn.execute_batch("PRAGMA query_only = 1;")).expect("应当拿得到连接").expect("应当能设 PRAGMA");
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown::default(),
            "写库失败时冷却还在，不能报「已解除」"
        );
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_some(), "写库失败，冷却应当原样留着");

        handle.with(|conn| conn.execute_batch("PRAGMA query_only = 0;")).expect("应当拿得到连接").expect("应当能恢复 PRAGMA");
        assert_eq!(
            store.clear_policy_cooldown(&id, "m-cap"),
            ClearedCooldown { account: true, model: false, provider: true },
            "写库恢复后照常解除并如实报告"
        );
        assert!(store.policy_cooldown_for(DEFAULT_PROVIDER_ID, "m-cap").is_none());
    }
}
