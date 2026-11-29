use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::access;

/// `kv` 表中的本机直连采集配置键（已登记在 `db::schema::RESERVED_KV_KEYS`）。
pub const KV_KEY: &str = "localDirectAgents";

pub const DEFAULT_POLL_INTERVAL_SECS: u64 = 30;
pub const MIN_POLL_INTERVAL_SECS: u64 = 10;
pub const MAX_POLL_INTERVAL_SECS: u64 = 3600;
const MAX_CUSTOM_PATHS_PER_AGENT: usize = 32;

fn default_true() -> bool {
    true
}

fn default_interval() -> u64 {
    DEFAULT_POLL_INTERVAL_SECS
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectAgentConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub custom_paths: Vec<String>,
}

impl Default for LocalDirectAgentConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            custom_paths: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_interval")]
    pub poll_interval_secs: u64,
    #[serde(default)]
    pub agents: BTreeMap<String, LocalDirectAgentConfig>,
}

impl Default for LocalDirectSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_interval_secs: DEFAULT_POLL_INTERVAL_SECS,
            agents: BTreeMap::new(),
        }
    }
}

impl LocalDirectSettings {
    pub fn agent_enabled(&self, collector_id: &str, pack_default_enabled: bool) -> bool {
        self.enabled
            && self
                .agents
                .get(collector_id)
                .map(|cfg| cfg.enabled)
                .unwrap_or(pack_default_enabled)
    }

    pub fn custom_paths_for(&self, collector_id: &str) -> &[String] {
        self.agents
            .get(collector_id)
            .map(|cfg| cfg.custom_paths.as_slice())
            .unwrap_or(&[])
    }
}

fn normalize_custom_path(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_control) {
        return Err("自定义路径不能包含换行等控制字符".to_string());
    }
    let trimmed_sep = if trimmed.len() > 3 {
        trimmed.trim_end_matches(['/', '\\'])
    } else {
        trimmed
    };
    Ok(Some(trimmed_sep.to_string()))
}

fn dedup_paths(paths: Vec<String>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in paths {
        let Some(clean) = normalize_custom_path(&raw)? else {
            continue;
        };
        if out.len() >= MAX_CUSTOM_PATHS_PER_AGENT {
            return Err(format!(
                "每个采集插件最多支持 {MAX_CUSTOM_PATHS_PER_AGENT} 个自定义目录"
            ));
        }
        #[cfg(windows)]
        let key = clean.to_ascii_lowercase();
        #[cfg(not(windows))]
        let key = clean.clone();
        if seen.insert(key) {
            out.push(clean);
        }
    }
    Ok(out)
}

pub fn normalize_settings(mut settings: LocalDirectSettings) -> Result<LocalDirectSettings, String> {
    settings.poll_interval_secs = settings
        .poll_interval_secs
        .clamp(MIN_POLL_INTERVAL_SECS, MAX_POLL_INTERVAL_SECS);

    // 保留全部已有条目（含已卸载插件的历史自定义路径，重装后自动恢复），同时去重路径。
    let mut cleaned = BTreeMap::new();
    for (id, mut entry) in settings.agents {
        let slug = id.trim().to_ascii_lowercase();
        if !super::manifest::is_valid_slug(&slug) {
            continue;
        }
        entry.custom_paths = dedup_paths(entry.custom_paths)?;
        cleaned.insert(slug, entry);
    }
    // 为已安装但尚未建条目的采集插件补齐默认配置。
    for pack in super::manifest::list_installed() {
        cleaned
            .entry(pack.collector_id.clone())
            .or_insert_with(|| LocalDirectAgentConfig {
                enabled: pack.enabled,
                custom_paths: Vec::new(),
            });
    }
    settings.agents = cleaned;
    Ok(settings)
}

pub fn load() -> LocalDirectSettings {
    let Some(text) = access::kv_get(KV_KEY) else {
        return normalize_settings(LocalDirectSettings::default()).unwrap_or_default();
    };
    let parsed: LocalDirectSettings = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return normalize_settings(LocalDirectSettings::default()).unwrap_or_default(),
    };
    normalize_settings(parsed).unwrap_or_default()
}

pub fn save(settings: &LocalDirectSettings) -> Result<LocalDirectSettings, String> {
    let normalized = normalize_settings(settings.clone())?;
    let json = serde_json::to_string(&normalized)
        .map_err(|err| format!("本机直连配置序列化失败: {err}"))?;
    access::kv_put(KV_KEY, &json);
    Ok(normalized)
}

pub fn ensure_collector_entry(collector_id: &str, default_enabled: bool) {
    let mut current = load();
    current
        .agents
        .entry(collector_id.to_string())
        .or_insert_with(|| LocalDirectAgentConfig {
            enabled: default_enabled,
            custom_paths: Vec::new(),
        });
    let _ = save(&current);
}

pub fn set_collector_enabled(collector_id: &str, enabled: bool) {
    let mut current = load();
    let entry = current.agents.entry(collector_id.to_string()).or_default();
    entry.enabled = enabled;
    let _ = save(&current);
}

/// 将前端部分更新 JSON 合并进当前配置并持久化，同时回写对应已安装采集插件的启停状态。
pub fn update_from_json(payload: &Value) -> Result<LocalDirectSettings, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "配置内容必须是 JSON 对象".to_string())?;
    let mut current = load();
    if let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) {
        current.enabled = enabled;
    }
    if let Some(secs) = obj.get("pollIntervalSecs").and_then(Value::as_u64) {
        current.poll_interval_secs = secs;
    }
    let mut registry = super::manifest::CollectorRegistry::load();
    let mut registry_dirty = false;

    if let Some(agents) = obj.get("agents").and_then(Value::as_object) {
        for (id, raw_cfg) in agents {
            let slug = id.trim().to_ascii_lowercase();
            let installed_pack = registry.packs.iter_mut().find(|p| p.collector_id == slug);
            if installed_pack.is_none() && !current.agents.contains_key(&slug) {
                return Err(format!("未安装对应的本机采集插件：{id}"));
            }
            let Some(cfg_obj) = raw_cfg.as_object() else {
                return Err(format!("采集插件 {id} 的配置必须是对象"));
            };
            let entry = current.agents.entry(slug.clone()).or_default();
            if let Some(enabled) = cfg_obj.get("enabled").and_then(Value::as_bool) {
                entry.enabled = enabled;
                if let Some(pack) = installed_pack {
                    if pack.enabled != enabled {
                        pack.enabled = enabled;
                        registry_dirty = true;
                    }
                }
            }
            if let Some(paths_val) = cfg_obj.get("customPaths") {
                let paths_arr = paths_val
                    .as_array()
                    .ok_or_else(|| format!("采集插件 {id} 的自定义路径必须是数组"))?;
                let mut next = Vec::with_capacity(paths_arr.len());
                for item in paths_arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "自定义路径必须是字符串".to_string())?;
                    next.push(s.to_string());
                }
                entry.custom_paths = next;
            }
        }
    }
    if registry_dirty {
        registry.save()?;
    }
    save(&current)
}
