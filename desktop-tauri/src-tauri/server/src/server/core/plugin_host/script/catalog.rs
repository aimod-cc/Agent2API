use serde_json::{json, Value};

use super::storage::{Package, PackageSource};

mod cache;
mod refresh;
mod types;

pub(super) fn wake(force: bool) { refresh::wake(force); }
pub(super) fn wake_for_page_open() { refresh::wake_for_page_open(); }
pub(super) fn ensure_loaded() { refresh::ensure_loaded(); }
pub(crate) fn status() -> Value { cache::status() }
pub(crate) async fn refresh_now(force: bool) -> Result<(usize, usize, Option<String>), String> {
    refresh::refresh_now(force).await
}

pub(super) fn github_commit_for(repository: &str, reference: &str) -> Option<String> {
    cache::entries()
        .iter()
        .find(|entry| {
            entry
                .repository
                .as_ref()
                .is_some_and(|repo| repo.eq_ignore_ascii_case(repository))
                && (reference.is_empty() || entry.selector.eq_ignore_ascii_case(reference))
        })
        .and_then(|entry| entry.commit_sha.clone())
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(|sha| sha.to_ascii_lowercase())
}

pub(super) fn magpie_version_for(name: &str) -> Option<String> {
    cache::entries()
        .iter()
        .find(|entry| {
            entry.name == name
                && entry.source.starts_with("magpie:")
                && !entry.version.is_empty()
        })
        .map(|entry| entry.version.clone())
}

pub(super) fn npm_version_for(name: &str) -> Option<String> {
    cache::entries()
        .iter()
        .find(|entry| {
            entry.name == name
                && !entry.source.starts_with("github:")
                && !entry.version.is_empty()
        })
        .map(|entry| entry.version.clone())
}

pub(super) fn recommendations() -> Value {
    Value::Array(cache::entries().iter().map(types::Entry::public).collect())
}

pub(super) fn recommendation_count() -> usize {
    cache::entries().len()
}

/// 计算脚本生态总条数（与前端 `plugins-rows.ts` 去重口径一致）：
/// 返回 `(magpie_total, magpie_official, magpie_recommended, magpie_community)`。
pub(super) fn ecosystem_counts(installed: &[Package]) -> (usize, usize, usize, usize) {
    let entries = cache::entries();
    let mut official = 0usize;
    let mut recommended = 0usize;
    let mut community = 0usize;
    for package in installed {
        let pub_kind = types::installed_entry(package, &entries)
            .map(|e| e.publisher.as_str())
            .unwrap_or("third-party");
        match pub_kind {
            "official" => official += 1,
            "recommended" => recommended += 1,
            _ => community += 1,
        }
    }
    for entry in entries.iter() {
        let already_installed = installed.iter().any(|pack| {
            if pack.name != entry.name {
                return false;
            }
            match &pack.source {
                Some(PackageSource::Local { .. } | PackageSource::Uploaded { .. }) => false,
                Some(PackageSource::Github { repository, .. }) => entry
                    .repository
                    .as_ref()
                    .is_some_and(|known| known.eq_ignore_ascii_case(repository)),
                Some(PackageSource::Magpie { .. }) => entry.publisher != "third-party",
                None => !entry.source.starts_with("github:"),
            }
        });
        if already_installed {
            continue;
        }
        match entry.publisher.as_str() {
            "official" => official += 1,
            "recommended" => recommended += 1,
            _ => community += 1,
        }
    }
    (official + recommended + community, official, recommended, community)
}

pub(super) fn icon_sources(item: &Value) -> Vec<String> {
    cache::entries().iter().find(|entry| item["name"].as_str() == Some(entry.name.as_str())
        && item["source"].as_str() == Some(entry.source.as_str()))
        .map(|entry| entry.icon_sources.clone()).unwrap_or_default()
}

pub(super) fn package_metadata(package: &Package) -> Value {
    let entries = cache::entries();
    if let Some(entry) = types::installed_entry(package, &entries) { return entry.public(); }
    let repository = match &package.source {
        Some(PackageSource::Github { repository, .. }) => Some(repository.clone()),
        _ => None,
    };
    json!({ "publisher": "third-party", "magpieOfficial": false, "magpieRecommended": false,
        "repositoryUrl": repository.as_ref().map(|repo| format!("https://github.com/{repo}")),
        "repository": repository, "stars": Value::Null, "starsAt": 0, "downloads": 0 })
}

pub(super) fn package_name(package: &Package, _names: &std::collections::BTreeMap<String, String>) -> String {
    let entries = cache::entries();
    types::installed_entry(package, &entries).map(|entry| entry.label.clone())
        .or_else(|| super::storage::directory(package).ok().and_then(|directory| super::icons::manifest_name(&directory)))
        .unwrap_or_else(|| package.name.clone())
}

pub(super) fn label(id: &str) -> Option<&'static str> {
    Some(match id {
        "agy-cli" => "Antigravity (local agy CLI)",
        "minimax-code" => "MiniMax Code 国内版",
        "minimax-code-global" => "MiniMax Code 国际版",
        "deepaicode" => "DeepAI Code",
        "cloudflare-workers-ai" => "Cloudflare Workers AI",
        "codar" => "Codar (科搭)",
        "joycode" => "JoyCode",
        "agnes-code" => "Agnes Code",
        "river" => "River",
        "agnes" => "Agnes AI",
        "warp" => "Warp",
        "intern-inkstone" => "书生·端砚",
        "gcp-ai" => "GCP AI",
        "sap-aicore" => "SAP AI Core",
        "mclaw" => "MClaw",
        "wps-lingxi" => "WPS 灵犀",
        "github-copilot" => "GitHub Copilot",
        "kimi-work" => "Kimi Work",
        "cursor" => "Cursor",
        "devin" => "Devin",
        "factory" => "Factory",
        "zed" => "Zed",
        "grok" => "Grok",
        "opendesign" => "Open Design",
        "nous-portal" => "Nous Portal",
        "mimo-app" => "Xiaomi MiMo",
        "bedrock-sso" => "AWS Bedrock SSO",
        _ => return None,
    })
}
