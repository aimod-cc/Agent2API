use serde_json::{Map, Value};

use super::bindings::{
    active_conflict, enable_exclusive, normalize_name, put_binding, set_default, set_membership,
    Catalog,
};
use super::{CapabilityOverride, CustomModel, ModelRules, KEY_MODEL_RULES};
use crate::server::config;
use crate::server::errors::GatewayError;

type Result<T> = std::result::Result<T, GatewayError>;

fn conflict(message: impl Into<String>) -> GatewayError {
    GatewayError::with_status(409, message)
}

pub(super) fn mutate<T>(run: impl FnOnce(&mut ModelRules) -> Result<T>) -> Result<T> {
    config::try_update_raw_field(
        KEY_MODEL_RULES,
        |value| {
            let mut raw = Map::new();
            raw.insert(KEY_MODEL_RULES.to_string(), value.clone());
            let mut rules = ModelRules::from_raw(&raw);
            let result = run(&mut rules)?;
            *value = rules.to_value();
            Ok(result)
        },
        || GatewayError::new("模型配置保存失败，本次修改未生效；请检查数据库与磁盘空间"),
    )
}

pub fn set_state(provider: Option<&str>, id: &str, enabled: Option<bool>) -> Result<ModelRules> {
    let catalog = Catalog::current();
    mutate(|rules| {
        let owners = provider
            .map(|provider| vec![provider.to_string()])
            .unwrap_or_else(|| catalog.owners(rules, id));
        for owner in &owners {
            if catalog.target(rules, owner, id).is_none() {
                return Err(GatewayError::with_status(
                    404,
                    format!("该提供商的清单里没有模型「{id}」"),
                ));
            }
        }
        if let Some(enabled) = enabled {
            if provider.is_none() && enabled {
                rules
                    .disabled
                    .retain(|entry| !entry.id.eq_ignore_ascii_case(id));
            }
            for owner in owners {
                let target = catalog
                    .target(rules, &owner, id)
                    .unwrap_or_else(|| id.to_string());
                normalize_name(rules, &catalog, &owner, &target);
                if enabled {
                    enable_exclusive(rules, &catalog, &owner, &target, &target);
                } else {
                    set_default(rules, &catalog, &owner, &target, false);
                    normalize_name(rules, &catalog, &owner, &target);
                }
            }
            if provider.is_none() && !enabled {
                set_membership(&mut rules.disabled, None, id, true);
            }
        }
        Ok(rules.clone())
    })
}

/// 切换「新获取的模型默认自动启用」开关（默认 false：新发现的模型默认禁用，由用户按需启用）。
pub fn set_auto_enable_new_models(enabled: bool) -> Result<ModelRules> {
    mutate(|rules| {
        rules.auto_enable_new_models = enabled;
        Ok(rules.clone())
    })
}

/// 原子批量启停同一提供商下的多个模型（添加账号 / 获取模型弹窗一次提交）。
pub fn set_states_batch(provider: &str, items: &[(String, bool)]) -> Result<ModelRules> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err(GatewayError::bad_request("缺少提供商 id"));
    }
    let catalog = Catalog::current();
    mutate(|rules| {
        for (raw_id, enabled) in items {
            let id = raw_id.trim();
            if id.is_empty() {
                continue;
            }
            let Some(target) = catalog.target(rules, provider, id) else {
                return Err(GatewayError::with_status(
                    404,
                    format!("该提供商的清单里没有模型「{id}」"),
                ));
            };
            let seen_key = format!("seen:{provider}:{target}");
            if !rules
                .seeded
                .iter()
                .any(|item| item.eq_ignore_ascii_case(&seen_key))
            {
                rules.seeded.push(seen_key);
            }
            normalize_name(rules, &catalog, provider, &target);
            if *enabled {
                enable_exclusive(rules, &catalog, provider, &target, &target);
            } else {
                set_default(rules, &catalog, provider, &target, false);
                normalize_name(rules, &catalog, provider, &target);
            }
        }
        Ok(rules.clone())
    })
}

pub fn add_mapping(
    alias: &str,
    target: &str,
    provider: Option<&str>,
    reasoning: Option<Option<&str>>,
    owned_by: Option<Option<&str>>,
    enabled: Option<bool>,
    create: Option<bool>,
) -> Result<ModelRules> {
    let catalog = Catalog::current();
    mutate(|rules| {
        if config::routing_profiles().group_for_id(alias).is_some() {
            return Err(conflict("该对外模型 ID 已被自定义路由组占用"));
        }
        let target = provider
            .map(|owner| {
                if create == Some(true) {
                    catalog
                        .target(rules, owner, target)
                        .unwrap_or_else(|| catalog.stored_target(rules, owner, alias, target))
                } else {
                    catalog.stored_target(rules, owner, alias, target)
                }
            })
            .unwrap_or_else(|| target.to_string());
        let target = target.as_str();
        let canonical_target = provider
            .and_then(|owner| catalog.target(rules, owner, target))
            .unwrap_or_else(|| target.to_string());
        let is_default_binding = alias == canonical_target;
        let owners = provider
            .map(|provider| vec![provider.to_string()])
            .unwrap_or_else(|| catalog.owners(rules, target));
        let existing = provider
            .and_then(|owner| rules.binding(owner, alias, target).cloned())
            .or_else(|| {
                rules
                    .mappings
                    .iter()
                    .find(|mapping| {
                        provider.is_none()
                            && mapping.provider.is_none()
                            && mapping.alias == alias
                            && mapping.target.eq_ignore_ascii_case(target)
                    })
                    .cloned()
            });
        if create == Some(true) && (is_default_binding || existing.is_some()) {
            return Err(conflict(format!(
                "模型 ID「{alias}」已绑定到此上游模型，请直接使用已有绑定"
            )));
        }
        if create == Some(false) && existing.is_none() && !is_default_binding {
            return Err(GatewayError::with_status(
                404,
                format!("映射不存在: {alias} → {target}"),
            ));
        }
        if create != Some(true)
            && existing.is_none()
            && enabled == Some(false)
            && !is_default_binding
        {
            return Err(GatewayError::with_status(
                404,
                format!("映射不存在: {alias} → {target}"),
            ));
        }
        let target = existing
            .as_ref()
            .map(|mapping| mapping.target.as_str())
            .unwrap_or(target);
        let effective =
            enabled.unwrap_or_else(|| existing.as_ref().map_or(true, |mapping| mapping.enabled));
        let creating = !is_default_binding && existing.is_none();
        // 对外别名的名字只在**这一条别名是新建的**时候检查（`creating`）。
        //
        // 两个要点，缺一个都会踩坑：
        //   · **不在编辑时检查**：自映射绑定（alias == target）的「别名」就是上游
        //     模型 id，而上游 id 不保证是 ASCII —— 千问办公的 `高级` / `标准` 就是
        //     中文 id。那些行切开关 / 改思考等级走的也是这条接口，此时别名只是
        //     定位键，再拦就成了「模型页的开关点不动」。
        //   · **新建也不再限字符集**：判据见 `alias_name_valid`（中文可以，
        //     空 / 超长 / 带空白与控制字符不行）。
        if creating && !super::alias_name_valid(alias) {
            return Err(GatewayError::with_status(
                400,
                "映射名不能为空、不能含空格或换行，且不超过 128 个字符",
            ));
        }
        for owner in &owners {
            if (creating
                || enabled == Some(true)
                || (existing.is_none() && is_default_binding))
                && catalog.target(rules, owner, target).is_none()
                && (creating
                    || crate::server::core::providers::catalog::entry_id_in_manifest(
                        &catalog.manifest(rules, owner),
                        target,
                    )
                    .is_none())
            {
                return Err(GatewayError::with_status(
                    404,
                    format!("该提供商的清单里没有模型「{target}」"),
                ));
            }
            if creating && active_conflict(rules, &catalog, owner, alias, target) {
                return Err(conflict(format!(
                    "模型 ID「{alias}」在该提供商已有启用绑定，请先关闭它再添加"
                )));
            }
        }
        if creating && owners.is_empty() {
            return Err(GatewayError::with_status(
                404,
                format!("没有提供商承载上游模型「{target}」"),
            ));
        }
        if create == Some(true) || enabled.is_some() {
            for owner in &owners {
                normalize_name(rules, &catalog, owner, alias);
            }
        }
        put_binding(rules, provider, alias, target, reasoning, owned_by, enabled);
        for owner in owners {
            if creating || enabled == Some(true) {
                if effective {
                    enable_exclusive(rules, &catalog, &owner, alias, target);
                }
            } else if enabled == Some(false) && is_default_binding {
                set_default(rules, &catalog, &owner, &canonical_target, false);
            }
            normalize_name(rules, &catalog, &owner, alias);
        }
        Ok(rules.clone())
    })
}

pub fn add_custom(provider: &str, id: &str) -> Result<ModelRules> {
    let catalog = Catalog::current();
    mutate(|rules| {
        if config::routing_profiles().group_for_id(id).is_some() {
            return Err(conflict("该模型 ID 已被自定义路由组占用"));
        }
        if catalog.native_exists(provider, id)
            || rules.custom.iter().any(|model| model.matches(provider, id))
        {
            return Err(conflict(format!("模型 ID「{id}」已存在，请使用已有模型")));
        }
        if active_conflict(rules, &catalog, provider, id, id) {
            return Err(conflict(format!(
                "模型 ID「{id}」在该提供商已有启用绑定，请先关闭它再添加"
            )));
        }
        rules.custom.push(CustomModel {
            provider: provider.to_string(),
            id: id.to_string(),
        });
        enable_exclusive(rules, &catalog, provider, id, id);
        Ok(rules.clone())
    })
}

pub fn remove_custom(provider: &str, id: &str) -> Result<(ModelRules, bool)> {
    let catalog = Catalog::current();
    mutate(|rules| {
        let before = rules.custom.len();
        let native = catalog.native_exists(provider, id);
        if !native && rules.custom.iter().any(|model| model.matches(provider, id)) {
            normalize_name(rules, &catalog, provider, id);
        }
        rules.custom.retain(|model| !model.matches(provider, id));
        let removed = rules.custom.len() != before;
        if removed && !native {
            rules.disabled.retain(|entry| {
                !(entry.id.eq_ignore_ascii_case(id)
                    && entry
                        .provider
                        .as_deref()
                        .is_some_and(|owner| owner.eq_ignore_ascii_case(provider)))
            });
            rules.mappings.retain(|mapping| {
                !(mapping.target.eq_ignore_ascii_case(id)
                    && mapping
                        .provider
                        .as_deref()
                        .is_some_and(|owner| owner.eq_ignore_ascii_case(provider)))
            });
            rules
                .capabilities
                .retain(|entry| !entry.matches(provider, id));
        }
        Ok((rules.clone(), removed))
    })
}

pub fn remove_mapping(
    alias: &str,
    target: &str,
    provider: Option<&str>,
) -> Result<(ModelRules, bool)> {
    let catalog = Catalog::current();
    mutate(|rules| {
        let target = provider
            .map(|owner| catalog.stored_target(rules, owner, alias, target))
            .unwrap_or_else(|| target.to_string());
        let target = target.as_str();
        let exact_match = |mapping: &super::Mapping| {
            mapping.alias == alias
                && mapping.target.eq_ignore_ascii_case(target)
                && provider.map_or(true, |provider| {
                    mapping
                        .provider
                        .as_deref()
                        .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                })
        };
        let has_exact = rules.mappings.iter().any(exact_match);
        let matches_target_mapping = |mapping: &super::Mapping| {
            if has_exact || alias.eq_ignore_ascii_case(target) {
                exact_match(mapping)
            } else {
                mapping.alias.eq_ignore_ascii_case(alias)
                    && mapping.target.eq_ignore_ascii_case(target)
                    && provider.map_or(true, |provider| {
                        mapping
                            .provider
                            .as_deref()
                            .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
                    })
            }
        };
        let globals = rules
            .mappings
            .iter()
            .filter(|mapping| mapping.provider.is_none() && matches_target_mapping(mapping))
            .cloned()
            .collect::<Vec<_>>();
        let owners = catalog.owners(rules, target);
        let removed = rules.mappings.iter().any(matches_target_mapping);
        let normalizing = provider
            .map(|provider| vec![provider.to_string()])
            .unwrap_or_else(|| owners.clone());
        for owner in &normalizing {
            normalize_name(rules, &catalog, owner, alias);
        }
        rules
            .mappings
            .retain(|mapping| !matches_target_mapping(mapping));
        if let (Some(provider), Some(global)) = (provider, globals.first()) {
            for owner in owners
                .iter()
                .filter(|owner| !owner.eq_ignore_ascii_case(provider))
            {
                if rules.binding(owner, alias, target).is_none() {
                    rules.mappings.push(super::Mapping {
                        provider: Some(owner.clone()),
                        ..global.clone()
                    });
                }
            }
        }
        Ok((rules.clone(), removed))
    })
}

pub fn set_capabilities(
    provider: &str,
    id: &str,
    patch: &Map<String, Value>,
) -> Result<ModelRules> {
    mutate(|rules| {
        let index = rules
            .capabilities
            .iter()
            .position(|entry| entry.matches(provider, id));
        let mut values = index
            .map(|index| rules.capabilities[index].values.clone())
            .unwrap_or_default();
        for (key, value) in patch {
            if value.is_null() {
                values.remove(key);
            } else if let Some(value) = crate::server::core::capability::normalize_value(key, value)
            {
                values.insert(key.clone(), value);
            }
        }
        match index {
            Some(index) if values.is_empty() => {
                rules.capabilities.remove(index);
            }
            Some(index) => rules.capabilities[index].values = values,
            None if values.is_empty() => {}
            None => rules.capabilities.push(CapabilityOverride {
                provider: provider.to_string(),
                id: id.to_string(),
                values,
            }),
        }
        Ok(rules.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Db;

    fn init_isolated_db() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("创建临时目录失败");
        let db = Db::open(&dir.path().join("agent2api.db")).expect("打开库失败");
        config::init(Some(db));
        dir
    }

    #[test]
    fn toggle_default_and_custom_mappings_with_create_false() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::toggle_default_and_custom_mappings_with_create_false"
            ),
            || {
                let _dir = init_isolated_db();
                let provider = "workbuddy";
                let model = "claude-sonnet-4.5";
                let prefixed = "wb/claude-sonnet-4.5";

                add_custom(provider, model).expect("登记测试模型失败");
                add_mapping(prefixed, model, Some(provider), Some(Some("high")), None, None, None)
                    .expect("新增带前缀映射失败");

                // 禁用默认无前缀映射（alias == target）：默认绑定关闭，前缀映射保持启用
                let rules =
                    add_mapping(model, model, Some(provider), None, None, Some(false), Some(false))
                        .expect("禁用默认映射失败");
                assert!(!rules.default_enabled(provider, model));
                assert!(rules
                    .binding(provider, prefixed, model)
                    .is_some_and(|m| m.enabled));

                // 禁用再启用自定义映射：保持已绑定的思考等级不变
                let rules =
                    add_mapping(prefixed, model, Some(provider), None, None, Some(false), Some(false))
                        .expect("禁用自定义映射失败");
                let disabled_alias = rules
                    .binding(provider, prefixed, model)
                    .expect("前缀映射应存在");
                assert!(!disabled_alias.enabled);
                assert_eq!(disabled_alias.reasoning.as_deref(), Some("high"));

                let rules =
                    add_mapping(prefixed, model, Some(provider), None, None, Some(true), Some(false))
                        .expect("重新启用自定义映射失败");
                let enabled_alias = rules
                    .binding(provider, prefixed, model)
                    .expect("前缀映射应存在");
                assert!(enabled_alias.enabled);
                assert_eq!(enabled_alias.reasoning.as_deref(), Some("high"));

                // 重新启用默认无前缀映射
                let rules =
                    add_mapping(model, model, Some(provider), None, None, Some(true), Some(false))
                        .expect("重新启用默认映射失败");
                assert!(rules.default_enabled(provider, model));

                // create=false 切换不存在的自定义映射或不存在的模型默认映射都应返回 404
                let missing_alias = add_mapping(
                    "wb/missing",
                    model,
                    Some(provider),
                    None,
                    None,
                    Some(false),
                    Some(false),
                )
                .expect_err("不存在的映射应报错");
                assert_eq!(missing_alias.status_code, 404);

                let missing_default = add_mapping(
                    "no-such-model",
                    "no-such-model",
                    Some(provider),
                    None,
                    None,
                    Some(false),
                    Some(false),
                )
                .expect_err("不存在的模型默认映射应报错");
                assert_eq!(missing_default.status_code, 404);
                assert!(super::super::current()
                    .binding(provider, "no-such-model", "no-such-model")
                    .is_none());
            },
        );
    }

    #[test]
    fn case_only_alias_auto_disables_default_and_stays_independent() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::case_only_alias_auto_disables_default_and_stays_independent"
            ),
            || {
                let _dir = init_isolated_db();
                let provider = "workbuddy";
                let native = "Kimi-K3";
                let lower = "kimi-k3";
                let other = "Other-Model";

                add_custom(provider, native).expect("登记 Kimi-K3 失败");
                add_custom(provider, other).expect("登记 Other-Model 失败");

                // 精确同大小写的默认绑定不能重复新建
                let exact_dup =
                    add_mapping(native, native, Some(provider), None, None, None, Some(true))
                        .expect_err("精确同大小写默认绑定应拒绝新建");
                assert_eq!(exact_dup.status_code, 409);

                // 仅大小写不同的别名允许直接新建，并自动关闭默认绑定
                let rules = add_mapping(
                    lower,
                    native,
                    Some(provider),
                    Some(Some("high")),
                    None,
                    None,
                    Some(true),
                )
                .expect("新建仅大小写不同的别名应成功");
                assert!(!rules.default_enabled(provider, native));
                let alias_binding = rules
                    .binding(provider, lower, native)
                    .expect("小写别名应存在");
                assert!(alias_binding.enabled);
                assert_eq!(alias_binding.reasoning.as_deref(), Some("high"));

                // 同拼写重复新建仍被拦截
                let second_lower =
                    add_mapping(lower, native, Some(provider), None, None, None, Some(true))
                        .expect_err("完全相同的别名应拒绝重复新建");
                assert_eq!(second_lower.status_code, 409);

                // 跨目标冲突仍被拦截（kimi-k3 已启用指向 Kimi-K3，不能再新建 KIMI-K3 → Other-Model）
                let cross_conflict =
                    add_mapping("KIMI-K3", other, Some(provider), None, None, None, Some(true))
                        .expect_err("跨目标同名绑定应冲突");
                assert_eq!(cross_conflict.status_code, 409);

                // 两条绑定的思考等级各自独立
                let rules = add_mapping(
                    native,
                    native,
                    Some(provider),
                    Some(Some("low")),
                    None,
                    None,
                    Some(false),
                )
                .expect("更新默认绑定思考等级失败");
                assert_eq!(
                    rules
                        .binding(provider, native, native)
                        .and_then(|m| m.reasoning.as_deref()),
                    Some("low")
                );
                assert_eq!(
                    rules
                        .binding(provider, lower, native)
                        .and_then(|m| m.reasoning.as_deref()),
                    Some("high")
                );

                // 切回默认绑定时自动关闭大小写别名，反之亦然
                let rules =
                    add_mapping(native, native, Some(provider), None, None, Some(true), Some(false))
                        .expect("重新启用默认绑定失败");
                assert!(rules.default_enabled(provider, native));
                assert!(rules
                    .binding(provider, lower, native)
                    .is_some_and(|m| !m.enabled));

                let rules =
                    add_mapping(lower, native, Some(provider), None, None, Some(true), Some(false))
                        .expect("重新启用大小写别名失败");
                assert!(!rules.default_enabled(provider, native));
                assert!(rules
                    .binding(provider, lower, native)
                    .is_some_and(|m| m.enabled));

                // 删除大小写别名不影响默认绑定
                let (rules, removed) =
                    remove_mapping(lower, native, Some(provider)).expect("删除大小写别名失败");
                assert!(removed);
                assert!(rules.binding(provider, lower, native).is_none());
                assert_eq!(
                    rules
                        .binding(provider, native, native)
                        .and_then(|m| m.reasoning.as_deref()),
                    Some("low")
                );
            },
        );
    }
}
