//! 用户自定义插件目录源配置管理（持久化在 config.json 的 pluginSources 字段）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::{config, logging};

use super::net;

const CONFIG_KEY: &str = "pluginSources";
const MAX_SOURCES: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomPluginSource {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: i64,
}

fn default_true() -> bool {
    true
}

pub fn list() -> Vec<CustomPluginSource> {
    let raw = config::with_raw(|raw| raw.get(CONFIG_KEY).cloned())
        .flatten()
        .unwrap_or(Value::Null);
    let Ok(items) = serde_json::from_value::<Vec<CustomPluginSource>>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|item| !item.id.is_empty() && net::validate_public_https_url(&item.url).is_ok())
        .take(MAX_SOURCES)
        .collect()
}

pub fn find(id: &str) -> Option<CustomPluginSource> {
    list().into_iter().find(|item| item.id == id)
}

fn save_all(items: &[CustomPluginSource]) -> Result<(), String> {
    let value = serde_json::to_value(items).map_err(|error| error.to_string())?;
    if !config::update_raw_field(CONFIG_KEY, value) {
        return Err("保存自定义插件源失败".to_string());
    }
    Ok(())
}

fn clean_name(raw: &str) -> Result<String, String> {
    let trimmed: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(64)
        .collect();
    if trimmed.is_empty() {
        return Err("插件源名称不能为空".to_string());
    }
    Ok(trimmed)
}

fn generate_id(existing: &[CustomPluginSource]) -> String {
    let now = logging::now_ms();
    for seq in 0u64..1000 {
        let candidate = format!("src-{:x}", now.unsigned_abs().wrapping_add(seq));
        if !existing.iter().any(|item| item.id == candidate) {
            return candidate;
        }
    }
    format!("src-{}", now.unsigned_abs())
}

pub fn add(name: &str, url: &str) -> Result<CustomPluginSource, String> {
    let mut items = list();
    if items.len() >= MAX_SOURCES {
        return Err(format!("最多支持添加 {MAX_SOURCES} 个自定义插件源"));
    }
    let name = clean_name(name)?;
    let parsed = net::validate_public_https_url(url)?;
    let normalized = parsed.to_string();
    if items
        .iter()
        .any(|item| item.url.eq_ignore_ascii_case(&normalized))
    {
        return Err("该插件源地址已存在".to_string());
    }
    let item = CustomPluginSource {
        id: generate_id(&items),
        name,
        url: normalized,
        enabled: true,
        created_at: logging::now_ms(),
    };
    items.push(item.clone());
    save_all(&items)?;
    Ok(item)
}

pub fn update(
    id: &str,
    name: Option<&str>,
    url: Option<&str>,
    enabled: Option<bool>,
) -> Result<CustomPluginSource, String> {
    let mut items = list();
    let index = items
        .iter()
        .position(|item| item.id == id)
        .ok_or_else(|| "找不到指定的自定义插件源".to_string())?;
    if let Some(next_name) = name {
        items[index].name = clean_name(next_name)?;
    }
    if let Some(next_url) = url {
        let normalized = net::validate_public_https_url(next_url)?.to_string();
        if items
            .iter()
            .enumerate()
            .any(|(i, item)| i != index && item.url.eq_ignore_ascii_case(&normalized))
        {
            return Err("该插件源地址已存在".to_string());
        }
        items[index].url = normalized;
    }
    if let Some(next_enabled) = enabled {
        items[index].enabled = next_enabled;
    }
    let saved = items[index].clone();
    save_all(&items)?;
    Ok(saved)
}

pub fn remove(id: &str) -> Result<(), String> {
    let mut items = list();
    let before = items.len();
    items.retain(|item| item.id != id);
    if items.len() == before {
        return Err("找不到指定的自定义插件源".to_string());
    }
    save_all(&items)?;
    let _ = crate::server::core::task_state::store_value(
        &super::catalog::custom_source_key(id),
        Value::Null,
    );
    Ok(())
}
