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

pub fn seed_hidden_disabled(
    provider: &str,
    label: &str,
    entries: &[(String, &str)],
) -> Option<String> {
    let disabled = super::mutations::mutate(|rules| {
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
        Ok(disabled)
    })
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


const CATALOG_AUTO_ENABLE_MIGRATION: &str = "migration:catalog-auto-enable-v1";

/// 一次性兼容迁移：将升级前已经存在于本地缓存目录里的模型标记为已见过（`seen:<provider>:<id>`），
/// 不改动它们的启停状态；此后任何新发现的模型才按 `auto_enable_new_models`（默认关闭）策略处理。
pub fn migrate_catalog_auto_enable(entries: &[(String, Vec<String>)]) -> Option<String> {
    let marked = super::mutations::mutate(|rules| {
        if rules
            .seeded
            .iter()
            .any(|item| item.eq_ignore_ascii_case(CATALOG_AUTO_ENABLE_MIGRATION))
        {
            return Ok(0usize);
        }
        let mut count = 0usize;
        for (provider, ids) in entries {
            let provider = provider.trim();
            if provider.is_empty() {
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
        }
        rules.seeded.push(CATALOG_AUTO_ENABLE_MIGRATION.to_string());
        Ok(count)
    })
    .ok()?;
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
    let disabled = super::mutations::mutate(|rules| {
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
        Ok(disabled)
    })
    .ok()?;
    if disabled.is_empty() {
        return None;
    }
    Some(format!(
        "🧩 {label} 新发现 {} 个模型，已按默认关闭策略停用（可在模型管理中按需开启）",
        disabled.len()
    ))
}
