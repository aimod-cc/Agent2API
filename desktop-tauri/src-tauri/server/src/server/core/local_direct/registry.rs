use std::collections::HashMap;

use serde_json::{json, Value};

use crate::server::request_stats::RequestStats;

use super::manifest;
use super::roots;
use super::settings::LocalDirectSettings;

/// 供「Agent 配置 → 本机直连采集」消费的动态采集插件运行卡片列表。
pub fn agent_cards_json(
    settings: &LocalDirectSettings,
    stats: &RequestStats,
    agent_errors: &HashMap<String, String>,
) -> Vec<Value> {
    let db_stats = stats.local_direct_agent_stats();
    let installed = manifest::list_installed();
    installed
        .into_iter()
        .map(|pack| {
            let cfg = settings
                .agents
                .get(&pack.collector_id)
                .cloned()
                .unwrap_or_else(|| super::settings::LocalDirectAgentConfig {
                    enabled: pack.enabled,
                    custom_paths: Vec::new(),
                });
            let resolved = roots::discover_for_manifest(&pack.allowed_roots, &cfg.custom_paths);
            let detected = resolved.primary.iter().any(|r| !r.custom && r.exists);
            let row_stats = db_stats.get(&pack.collector_id).cloned().unwrap_or_default();
            let has_icon = manifest::resolve_icon_file(&pack.id).is_some();
            let icon_url = if has_icon {
                format!("/plugins/collector-icons/{}", pack.id)
            } else {
                String::new()
            };
            let last_error = agent_errors.get(&pack.collector_id).cloned();
            let enabled = pack.enabled && cfg.enabled;

            json!({
                "id": pack.collector_id,
                "packId": pack.id,
                "name": pack.name,
                "description": pack.description,
                "version": pack.version,
                "signed": pack.signed,
                "verified": pack.verified,
                "source": pack.source,
                "sourceInfo": pack.effective_source(),
                "homepage": pack.homepage,
                "iconUrl": icon_url,
                "pathHint": pack.path_hint,
                "pathNote": pack.path_note,
                "enabled": enabled,
                "detected": detected,
                "detectedRoots": resolved.primary,
                "customPaths": cfg.custom_paths,
                "allowedRoots": pack.allowed_roots,
                "requires": pack.requires,
                "requests": row_stats.requests,
                "totalTokens": row_stats.total_tokens,
                "lastTs": row_stats.last_ts,
                "lastError": last_error,
            })
        })
        .collect()
}

/// 供「插件 → 本机采集」管理栏消费的已安装采集插件视图。
pub fn installed_packs_json(
    settings: &LocalDirectSettings,
    stats: &RequestStats,
    agent_errors: &HashMap<String, String>,
) -> Vec<Value> {
    agent_cards_json(settings, stats, agent_errors)
}
