use std::collections::HashMap;

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::LogEntry;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogView {
    Important,
    #[default]
    All,
    Debug,
}

impl LogView {
    pub fn parse(value: &str) -> Self {
        match value {
            "important" => Self::Important,
            "debug" => Self::Debug,
            _ => Self::All,
        }
    }

    pub fn matches(self, entry: &LogEntry) -> bool {
        match self {
            Self::Important => matches!(entry.level.as_str(), "warn" | "error")
                || entry.level != "debug" && entry.data.as_ref()
                    .and_then(|data| data.get("routine")).and_then(Value::as_bool) != Some(true),
            Self::Debug => entry.level == "debug",
            Self::All => true,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogGroup {
    pub id: u64,
    pub first_ts: i64,
    pub last_ts: i64,
    pub count: usize,
    pub entry: LogEntry,
    pub entries: Vec<LogEntry>,
}

pub fn category_for_tag(tag: &str) -> Option<&'static str> {
    match tag.trim_matches(['[', ']']) {
        "Server" | "Init" | "Logs" | "HTTP" | "Storage" => Some("server"),
        "Config" | "Security" => Some("config"),
        "Login" | "Auth" => Some("auth"),
        "Accounts" | "Usage" => Some("account"),
        "Models" | "Model" => Some("model"),
        "Upstream" | "Billing" | "Activity" => Some("upstream"),
        "Desensitize" => Some("desensitize"),
        "Checkin" => Some("checkin"),
        "Maintenance" => Some("maintenance"),
        "Update" => Some("update"),
        "Plugin" => Some("plugin"),
        _ => None,
    }
}

fn split_tags(message: &str) -> (Vec<&str>, &str) {
    let mut tags = Vec::new();
    let mut text = message.trim();
    if let Some(rest) = text.strip_prefix("Plugin ") {
        tags.push("Plugin");
        text = rest.trim_start();
    }
    while text.starts_with('[') {
        let Some(end) = text.find(']') else { break };
        let tag = &text[1..end];
        if tag.is_empty() || tag.len() > 48 || tag.contains(char::is_whitespace) {
            break;
        }
        tags.push(tag);
        text = text[end + 1..].trim_start();
    }
    (tags, text)
}

fn string_field<'a>(data: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// 历史库里已写入的账号配置变更曾因文案含「失败重试 / 失败后换号」被误判为 error，
/// 读出时按 info 还原（真正带有失败数量的批量修改除外）。
fn is_legacy_false_error_account_event(text: &str) -> bool {
    if let Some(rest) = text.strip_prefix("✏️").map(str::trim_start) {
        if rest.starts_with("账号已更新:") || rest.starts_with("CatPaw 账号已更新:") {
            return true;
        }
    }
    if text.starts_with("🔀 批量修改 ") {
        if let Some((_, tail)) = text.rsplit_once("）: 成功 ") {
            return !tail.contains("失败");
        }
    }
    false
}

// 旧插件把 verbose 写成了 info；只识别已知的过程消息，不降低警告和错误。
pub fn prepare(mut entry: LogEntry) -> LogEntry {
    // `entry.data` 已经在本条记录里独占，直接取走 map 即可；原先用
    // `as_object().cloned()` 会把每条日志的 data 整份深拷贝一次，日志页
    // 一次要过几万条时这是纯白花的内存与时间。
    let mut data = match entry.data.take() {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let (tags, text) = split_tags(&entry.message);
    let plugin = tags.contains(&"Plugin") || string_field(&data, "source") == Some("plugin");
    let category = tags.iter().rev().find_map(|tag| category_for_tag(tag));
    if let Some(category) = category {
        if matches!(entry.category.as_str(), "server" | "plugin") && entry.category != category {
            data.entry("originalCategory")
                .or_insert_with(|| json!(entry.category));
            entry.category = category.to_string();
        }
    }
    if plugin {
        data.entry("source").or_insert_with(|| json!("plugin"));
        super::plugin_events::prepare(text, &mut data);
    }
    if let Some(tag) = tags.iter().rev().find(|tag| **tag != "Plugin") {
        data.entry("component").or_insert_with(|| json!(tag));
    }

    let http_request = text.split_once(' ').filter(|(method, url)| {
        matches!(
            *method,
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
        ) && (url.starts_with("https://") || url.starts_with("http://"))
    });
    // 历史库里已写入的正常 Wasm 沙盒资源统计按调试详情还原，避免继续留在重要事件里。
    let wasm_compute_usage = entry.category == "plugin"
        && text == "Wasm 插件计算用量"
        && data.contains_key("compute")
        && data.get("reason").is_none_or(Value::is_null);
    // 历史库里每轮定期扫描写入的正常 `[LocalDirect] 已导入 N 条本机直连请求` 按常规后台事件还原，避免刷屏重要事件。
    let local_direct_import = tags.contains(&"LocalDirect")
        && entry.level == "info"
        && text.starts_with("已导入 ")
        && text.contains("本机直连请求");
    if local_direct_import {
        data.entry("routine").or_insert(Value::Bool(true));
    }
    let legacy_detail = (plugin
        && (http_request.is_some()
            || text.contains("出站归一：")
            || text.starts_with("首条消息非 system，已注入系统消息：")))
        || wasm_compute_usage;
    if legacy_detail && entry.level == "info" {
        data.entry("originalLevel")
            .or_insert_with(|| json!(entry.level));
        entry.level = "debug".to_string();
    } else if entry.category == "account"
        && entry.level == "error"
        && is_legacy_false_error_account_event(text)
    {
        data.entry("originalLevel")
            .or_insert_with(|| json!(entry.level));
        entry.level = "info".to_string();
    }
    let summary = if http_request.is_some() {
        if tags.contains(&"Billing") {
            "计费接口请求"
        } else {
            "上游接口请求"
        }
    } else if text.contains("出站归一：") {
        "出站参数归一"
    } else if text.starts_with("首条消息非 system，已注入系统消息：") {
        "补充系统消息"
    } else if wasm_compute_usage {
        "Wasm 插件沙盒资源统计"
    } else {
        text
    };
    if wasm_compute_usage {
        data.insert("summary".into(), json!(summary));
    } else {
        data.entry("summary").or_insert_with(|| json!(summary));
        if summary != text {
            data.entry("detail").or_insert_with(|| json!(text));
        }
    }
    if let Some((method, _)) = http_request {
        data.entry("httpMethod").or_insert_with(|| json!(method));
    }
    entry.data = Some(Value::Object(data));
    entry
}

// 未携带账号上下文的记录不能确认属于同一操作，保守地逐条保留。
pub(super) const MAX_FOLD_WINDOW_MS: i64 = 86_400_000;
pub(super) const DEFAULT_FOLD_WINDOW_MS: i64 = 30_000;

pub(super) fn group_key(entry: &LogEntry) -> Option<String> {
    if let Some(key) = super::plugin_events::group_key(entry) { return Some(key); }
    let data = entry.data.as_ref()?.as_object()?;
    let account = string_field(data, "account")
        .or_else(|| string_field(data, "accountId"))
        .or_else(|| string_field(data, "from"));
    if entry.level != "debug" && account.is_none() {
        return None;
    }
    if string_field(data, "source") == Some("plugin") && account.is_none() {
        return None;
    }
    // 原先这里会先把 context 整份克隆成新 Map，再 `json!` 序列化；每条日志
    // 多一次深拷贝。分组键只是用来比较相等，不需要拥有数据 —— 直接用引用
    // 序列化，省掉这次克隆。
    let key = (
        entry.level.as_str(),
        entry.category.as_str(),
        entry.message.as_str(),
        ContextField(data),
    );
    serde_json::to_string(&key).ok()
}

/// `data` 里除几个随请求变化 / 仅用于展示的键之外的全部字段。
struct ContextField<'a>(&'a Map<String, Value>);

impl serde::Serialize for ContextField<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in self.0 {
            if matches!(
                key.as_str(),
                "callId" | "durationMs" | "accountName" | "providerLabel"
            ) {
                continue;
            }
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

pub(super) fn group_window(entry: &LogEntry) -> i64 {
    let credential_failure = entry.level == "error" && entry.data.as_ref().is_some_and(|data| {
        data.get("action").and_then(Value::as_str) == Some("credential.refresh")
            && data.get("outcome").and_then(Value::as_str) == Some("failed")
            && data.get("credentialStamp").and_then(Value::as_array)
                .is_some_and(|stamp| stamp.len() == 2 && stamp.iter().all(Value::is_number))
    });
    // 凭证指纹属于分组键，更新凭证后的新故障不会并入旧组。
    if credential_failure { MAX_FOLD_WINDOW_MS } else { DEFAULT_FOLD_WINDOW_MS }
}

/// 快速前置判断一条原始日志 JSON 文本在流式聚合时**有没有可能**产生折叠键。
///
/// 凡是返回 `false` 的行（非 debug 且没有账号 / 来源 / 插件启动字段）在页外统计阶段
/// 可直接跳过 JSON 解析与 `group_key` 序列化，数学上等价于 `group_key(entry).is_none()`。
pub(super) fn may_fold_raw(level: &str, message: &str, data_raw: Option<&str>) -> bool {
    if message.starts_with('[') {
        return true;
    }
    let Some(raw) = data_raw.map(str::trim).filter(|s| !s.is_empty() && *s != "null") else {
        return false;
    };
    if level == "debug" {
        return raw.starts_with('{');
    }
    raw.contains("\"account\"")
        || raw.contains("\"accountId\"")
        || raw.contains("\"from\"")
        || (matches!(level, "warn" | "error") && raw.contains("\"plugin.startup\""))
}

/// 按页折叠并返回 `(分组总数, 当前页分组)`。
///
/// 与「先构造全部分组、再 skip/take」的区别在**只为当前页保留完整条目**：
/// 日志页一次要过几万条记录，而一页只有几十组；全量构造会把每条日志的
/// data / entry 都克隆一遍（每组至少两份），翻页时白花的内存和 CPU 远大于
/// 分页本身。分组总数仍按全量算（分页器需要它），但页外组只留
/// first/last/count 这几个标量。
pub fn groups_paged(
    entries: Vec<LogEntry>,
    aggregate: bool,
    offset: usize,
    limit: usize,
) -> (usize, Vec<LogGroup>) {
    if !aggregate {
        let grouped = entries.len();
        let groups = entries
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|entry| LogGroup {
                id: entry.id,
                first_ts: entry.ts,
                last_ts: entry.ts,
                count: 1,
                entries: vec![entry.clone()],
                entry,
            })
            .collect();
        return (grouped, groups);
    }

    struct State {
        first_ts: i64,
        /// 分组内**最新**一条的 ts（本轮按 id 倒序遍历，第一条就是最新的）。
        /// 窗口判断始终拿它比，与原先 `groups` 的行为逐字一致。
        last_ts: i64,
        count: usize,
        /// 落在当前页时，指向 `page` 里的下标；页外组为 None。
        page_index: Option<usize>,
    }

    let mut states: Vec<State> = Vec::new();
    let mut recent: HashMap<String, usize> = HashMap::new();
    let mut page: Vec<LogGroup> = Vec::new();

    for entry in entries {
        let key = group_key(&entry);
        if let Some(index) = key.as_ref().and_then(|key| recent.get(key)).copied() {
            let state = &mut states[index];
            if entry.ts <= state.last_ts && state.last_ts.saturating_sub(entry.ts) <= group_window(&entry) {
                state.first_ts = state.first_ts.min(entry.ts);
                state.count += 1;
                if let Some(page_index) = state.page_index {
                    let group = &mut page[page_index];
                    group.first_ts = group.first_ts.min(entry.ts);
                    group.count += 1;
                    group.entries.push(entry);
                }
                continue;
            }
        }
        let index = states.len();
        if let Some(key) = key {
            recent.insert(key, index);
        }
        let in_page = index >= offset && index < offset + limit;
        let entry_id = entry.id;
        let entry_ts = entry.ts;
        let page_index = if in_page {
            page.push(LogGroup {
                id: entry_id,
                first_ts: entry_ts,
                last_ts: entry_ts,
                count: 1,
                entry: entry.clone(),
                entries: vec![entry],
            });
            Some(page.len() - 1)
        } else {
            None
        };
        states.push(State {
            first_ts: entry_ts,
            last_ts: entry_ts,
            count: 1,
            page_index,
        });
    }
    (states.len(), page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_direct_import_info_is_marked_routine_and_hidden_from_important_view() {
        let legacy = prepare(LogEntry {
            id: 1,
            ts: 1_760_000_000_000,
            level: "info".to_string(),
            category: "server".to_string(),
            message: "[LocalDirect] 已导入 5 条本机直连请求（去重网关同源 0 条）".to_string(),
            data: None,
        });
        assert_eq!(
            legacy.data.as_ref().and_then(|d| d.get("routine")).and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            legacy.data.as_ref().and_then(|d| d.get("component")).and_then(Value::as_str),
            Some("LocalDirect")
        );
        assert!(!LogView::Important.matches(&legacy));
        assert!(LogView::All.matches(&legacy));

        let err = prepare(LogEntry {
            id: 2,
            ts: 1_760_000_001_000,
            level: "error".to_string(),
            category: "server".to_string(),
            message: "[LocalDirect] 本机直连扫描任务异常: test".to_string(),
            data: None,
        });
        assert!(LogView::Important.matches(&err));
    }
}
