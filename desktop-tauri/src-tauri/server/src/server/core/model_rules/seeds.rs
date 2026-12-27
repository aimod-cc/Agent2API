use super::{set_membership, Mapping, ModelRules};

const EXTRA_ALIASES: &[(&str, &str, &str)] = &[
    ("raccoon", "sn-deepseek-v4-1-flash", "deepseek-v4.1-flash"),
    (
        "cline-free",
        "cline-free/deepseek-v4.1-flash",
        "deepseek-v4.1-flash",
    ),
    ("cline-free", "z-ai/glm-5.3-flash", "glm-5.3-flash"),
];

pub(super) fn seed_extra_aliases(
    rules: &mut ModelRules,
    provider: &str,
    id: &str,
    ids: &[String],
    added: &mut Vec<String>,
) -> bool {
    let mut touched = false;
    for (owner, target, alias) in EXTRA_ALIASES {
        if !owner.eq_ignore_ascii_case(provider) || !target.eq_ignore_ascii_case(id) {
            continue;
        }
        let key = format!("{provider}:{id}#alias:{alias}");
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&key))
        {
            continue;
        }
        rules.seeded.push(key);
        touched = true;
        if ids.iter().any(|other| other.eq_ignore_ascii_case(alias)) {
            continue;
        }
        let exists = rules.mappings.iter().any(|mapping| {
            mapping.alias.eq_ignore_ascii_case(alias)
                && mapping.target.eq_ignore_ascii_case(target)
                && mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
        });
        if exists {
            continue;
        }
        let occupied = rules.mappings.iter().any(|mapping| {
            mapping.alias.eq_ignore_ascii_case(alias)
                && mapping
                    .provider
                    .as_deref()
                    .map_or(true, |owner| owner.eq_ignore_ascii_case(provider))
        });
        rules.mappings.push(Mapping {
            alias: alias.to_string(),
            target: id.to_string(),
            provider: Some(provider.to_string()),
            reasoning: None,
            owned_by: None,
            enabled: !occupied,
        });
        if !occupied {
            added.push(format!("{alias} → {id}"));
        }
    }
    touched
}

pub const QODER_DEFAULT_ENABLED: &[&str] = &[];

pub fn seed_qoder_defaults(_provider: &str, _label: &str, _ids: &[String]) -> Option<String> {
    None
}

pub fn migrate_qoder_default_enabled() -> Option<String> {
    migrate_whitelist_disabled(
        "migration:qoder-visibility-v1",
        &["qoder", "qoder-intl"],
        "Qoder",
    )
}

pub fn migrate_workbuddy_default_enabled() -> Option<String> {
    migrate_whitelist_disabled(
        "migration:workbuddy-visibility-v1",
        &["workbuddy", "workbuddy-intl"],
        "WorkBuddy",
    )
}

fn migrate_whitelist_disabled(mark: &str, providers: &[&str], label: &str) -> Option<String> {
    let reopened = super::mutations::mutate(|rules| {
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(mark))
        {
            return Ok(Vec::new());
        }
        let mut reopened = Vec::new();
        let targets = rules
            .disabled
            .iter()
            .filter_map(|entry| {
                entry
                    .provider
                    .as_ref()
                    .filter(|owner| {
                        providers
                            .iter()
                            .any(|provider| owner.eq_ignore_ascii_case(provider))
                    })
                    .map(|provider| (provider.clone(), entry.id.clone()))
            })
            .collect::<Vec<_>>();
        for (provider, id) in targets {
            let legacy_key = format!("{provider}:{id}");
            if !rules
                .seeded
                .iter()
                .any(|item| item.eq_ignore_ascii_case(&legacy_key))
            {
                continue;
            }
            set_membership(&mut rules.disabled, Some(&provider), &id, false);
            reopened.push(format!("{provider}/{id}"));
        }
        rules.seeded.push(mark.to_string());
        Ok(reopened)
    })
    .ok()?;
    if reopened.is_empty() {
        return None;
    }
    Some(format!(
        "🧩 {label} 迁移: 重新打开 {} 个被旧白名单误关的模型 [{}]",
        reopened.len(),
        reopened.join(", ")
    ))
}

fn apply_hidden_disabled(
    rules: &mut ModelRules,
    provider: &str,
    entries: &[(String, &str)],
) -> Vec<String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Vec::new();
    }
    let mut disabled = Vec::new();
    for (id, visibility) in entries {
        let id = id.trim();
        if id.is_empty() || *visibility != "hidden" {
            continue;
        }
        let key = format!("visibility:{provider}:{id}");
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&key))
        {
            continue;
        }
        rules.seeded.push(key);
        if rules.default_enabled(provider, id) {
            set_membership(&mut rules.disabled, Some(provider), id, true);
            disabled.push(id.to_string());
        }
    }
    disabled
}

pub fn seed_hidden_disabled(
    provider: &str,
    label: &str,
    entries: &[(String, &str)],
) -> Option<String> {
    let provider = provider.trim();
    if provider.is_empty()
        || !entries
            .iter()
            .any(|(id, visibility)| !id.trim().is_empty() && *visibility == "hidden")
    {
        return None;
    }
    let disabled =
        super::mutations::mutate(|rules| Ok(apply_hidden_disabled(rules, provider, entries)))
            .ok()?;
    if disabled.is_empty() {
        return None;
    }
    Some(format!(
        "🧩 {label}可见性规则: 默认关闭 {} 个不可见模型 [{}]",
        disabled.len(),
        disabled.join(", ")
    ))
}


/// 按提供商粒度执行一次性兼容迁移：将升级前已存在于本地缓存目录里的模型标记为已见过
/// （`seen:<provider>:<id>`）并写入 `seen-init:<provider>`，不改动它们的启停状态；
/// 这样即使外部插件在启动后期才完成装配，也会独立补齐迁移而不被早先启动的内置家标记跳过。
fn apply_catalog_auto_enable_migration(
    rules: &mut ModelRules,
    entries: &[(String, Vec<String>)],
) -> usize {
    let mut count = 0usize;
    for (provider, ids) in entries {
        let provider = provider.trim();
        if provider.is_empty() {
            continue;
        }
        let init_key = format!("seen-init:{provider}");
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&init_key))
        {
            continue;
        }
        for raw_id in ids {
            let id = raw_id.trim();
            if id.is_empty() {
                continue;
            }
            let key = format!("seen:{provider}:{id}");
            if !rules
                .seeded
                .iter()
                .any(|item| item.eq_ignore_ascii_case(&key))
            {
                rules.seeded.push(key);
                count += 1;
            }
        }
        rules.seeded.push(init_key);
    }
    count
}

fn apply_new_catalog_models_disabled(
    rules: &mut ModelRules,
    provider: &str,
    ids: &[String],
) -> Vec<String> {
    let provider = provider.trim();
    if provider.is_empty() || ids.is_empty() {
        return Vec::new();
    }
    let mut disabled = Vec::new();
    for raw_id in ids {
        let id = raw_id.trim();
        if id.is_empty() {
            continue;
        }
        let key = format!("seen:{provider}:{id}");
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&key))
        {
            continue;
        }
        rules.seeded.push(key);
        if !rules.auto_enable_new_models && !rules.is_disabled(provider, id) {
            set_membership(&mut rules.disabled, Some(provider), id, true);
            disabled.push(id.to_string());
        }
    }
    let init_key = format!("seen-init:{provider}");
    if !rules
        .seeded
        .iter()
        .any(|item| item.eq_ignore_ascii_case(&init_key))
    {
        rules.seeded.push(init_key);
    }
    disabled
}

pub fn migrate_catalog_auto_enable(entries: &[(String, Vec<String>)]) -> Option<String> {
    let marked = super::mutations::mutate(|rules| Ok(apply_catalog_auto_enable_migration(rules, entries))).ok()?;
    if marked == 0 {
        return None;
    }
    Some(format!(
        "🧩 模型默认策略迁移: 已保留 {marked} 个历史已发现模型的当前启停状态"
    ))
}

/// 目录刷新落地后登记新发现的模型：
/// - 若 `auto_enable_new_models == false`（默认），首次见到的模型自动禁用，由用户按需启用；
/// - 若 `auto_enable_new_models == true`，首次见到的模型保持启用，但同样登记 `seen:` 以防后续重复处理。
pub fn seed_new_catalog_models_disabled(
    provider: &str,
    label: &str,
    ids: &[String],
) -> Option<String> {
    let provider = provider.trim();
    if provider.is_empty() || ids.is_empty() {
        return None;
    }
    let disabled =
        super::mutations::mutate(|rules| Ok(apply_new_catalog_models_disabled(rules, provider, ids)))
            .ok()?;
    if disabled.is_empty() {
        return None;
    }
    Some(format!(
        "🧩 {label} 新发现 {} 个模型，已按默认关闭策略停用（可在模型管理中按需开启）",
        disabled.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_provider_migration_handles_late_loaded_plugins_without_disabling_existing_models() {
        let mut rules = ModelRules::default();
        // 第一批启动仅加载了内置提供商
        let first_marked = apply_catalog_auto_enable_migration(
            &mut rules,
            &[("builtin".to_string(), vec!["m1".to_string()])],
        );
        assert_eq!(first_marked, 1);

        // 第二批启动外部插件 workbuddy 装配完成后再次迁移，不能被先前的迁移跳过
        let second_marked = apply_catalog_auto_enable_migration(
            &mut rules,
            &[
                ("builtin".to_string(), vec!["m1".to_string()]),
                (
                    "workbuddy".to_string(),
                    vec!["old-a".to_string(), "old-b".to_string()],
                ),
            ],
        );
        assert_eq!(second_marked, 2);
        assert!(rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case("seen-init:workbuddy")));

        // 随后刷新 workbuddy：旧模型应保持启用，只有新发现的 new-c 被默认禁用
        let disabled = apply_new_catalog_models_disabled(
            &mut rules,
            "workbuddy",
            &[
                "old-a".to_string(),
                "old-b".to_string(),
                "new-c".to_string(),
            ],
        );
        assert_eq!(disabled, vec!["new-c".to_string()]);
        assert!(!rules.is_disabled("workbuddy", "old-a"));
        assert!(!rules.is_disabled("workbuddy", "old-b"));
        assert!(rules.is_disabled("workbuddy", "new-c"));
    }

    #[test]
    fn fresh_provider_refresh_disables_all_new_models_and_prevents_later_migration_override() {
        let mut rules = ModelRules::default();
        let disabled = apply_new_catalog_models_disabled(
            &mut rules,
            "fresh-plugin",
            &["p1".to_string(), "p2".to_string()],
        );
        assert_eq!(disabled, vec!["p1".to_string(), "p2".to_string()]);
        assert!(rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case("seen-init:fresh-plugin")));

        let marked = apply_catalog_auto_enable_migration(
            &mut rules,
            &[(
                "fresh-plugin".to_string(),
                vec!["p1".to_string(), "p2".to_string(), "p3".to_string()],
            )],
        );
        assert_eq!(marked, 0);
        assert!(rules.is_disabled("fresh-plugin", "p1"));
        assert!(rules.is_disabled("fresh-plugin", "p2"));
    }

    #[test]
    fn hidden_visibility_seed_disables_hidden_models_once_and_respects_reenable() {
        let mut rules = ModelRules::default();
        let entries = vec![
            ("raccoon-090dd3".to_string(), "hidden"),
            ("raccoon-19b265".to_string(), "hidden"),
            ("sn-qwen4-max".to_string(), "shown"),
            ("raccoon-image".to_string(), "undeclared"),
        ];

        let disabled = apply_hidden_disabled(&mut rules, "raccoon", &entries);
        assert_eq!(
            disabled,
            vec!["raccoon-090dd3".to_string(), "raccoon-19b265".to_string()]
        );
        assert!(rules.is_disabled("raccoon", "raccoon-090dd3"));
        assert!(rules.is_disabled("raccoon", "raccoon-19b265"));
        assert!(!rules.is_disabled("raccoon", "sn-qwen4-max"));
        assert!(!rules.is_disabled("raccoon", "raccoon-image"));

        // 用户手动重新启用某个隐藏模型后，再次执行可见性种子不得重新关闭它
        set_membership(&mut rules.disabled, Some("raccoon"), "raccoon-090dd3", false);
        assert!(!rules.is_disabled("raccoon", "raccoon-090dd3"));

        let second = apply_hidden_disabled(&mut rules, "raccoon", &entries);
        assert!(second.is_empty());
        assert!(!rules.is_disabled("raccoon", "raccoon-090dd3"));
        assert!(rules.is_disabled("raccoon", "raccoon-19b265"));
    }
}
