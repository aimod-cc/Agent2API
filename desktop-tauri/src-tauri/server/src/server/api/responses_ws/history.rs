//! WebSocket 连接内的会话历史缓存：按 `stream_id` 隔离，带 LRU 淘汰与内存上限保护。

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::server::core::runtime_capacity::MemoryBudget;
use crate::server::logging;

/// 客户端没带 `stream_id` 时的缺省槽位（单会话客户端的常见形态）。
pub(super) const DEFAULT_STREAM_ID: &str = "default";

/// 单条连接最多同时缓存的 `stream_id` 槽位数；超限时按 LRU 淘汰最久未用的槽位。
pub(super) const MAX_STREAMS_PER_CONN: usize = 32;

/// 单个 `stream_id` 最多缓存的对话项条数。
pub(super) const MAX_HISTORY_ITEMS_PER_STREAM: usize = 2000;

/// 单条连接全部 `stream_id` 历史缓存合计的字节上限（32 MiB）。
pub(super) const MAX_HISTORY_BYTES_PER_CONN: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct StreamState {
    /// 累积的对话项：已发出过的 input 与已完成回合的 output，按时间顺序。
    history: Vec<Value>,
    /// 当前 `history` 序列化后的估算字节数。
    bytes: usize,
    /// 最近一次完成的 response id，`previous_response_id` 的匹配键。
    last_response_id: Option<String>,
    /// 最近一次访问序号，用于多 `stream_id` 场景下的 LRU 淘汰。
    last_used: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CommitOutcome {
    Stored { items: usize, bytes: usize },
    Evicted,
}

/// 一条 WebSocket 连接持有的全部会话历史及内存预算。
pub(super) struct StreamHistory {
    streams: HashMap<String, StreamState>,
    total_bytes: usize,
    tick: u64,
    memory: MemoryBudget,
    max_streams: usize,
    max_items_per_stream: usize,
    max_bytes: usize,
}

impl StreamHistory {
    pub(super) fn new() -> Self {
        Self::with_limits(
            MAX_STREAMS_PER_CONN,
            MAX_HISTORY_ITEMS_PER_STREAM,
            MAX_HISTORY_BYTES_PER_CONN,
        )
    }

    pub(super) fn with_limits(
        max_streams: usize,
        max_items_per_stream: usize,
        max_bytes: usize,
    ) -> Self {
        Self {
            streams: HashMap::new(),
            total_bytes: 0,
            tick: 0,
            memory: MemoryBudget::new(),
            max_streams: max_streams.max(1),
            max_items_per_stream: max_items_per_stream.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    pub(super) fn matches_previous(&self, stream_id: &str, previous_id: &str) -> bool {
        self.streams
            .get(stream_id)
            .and_then(|entry| entry.last_response_id.as_deref())
            == Some(previous_id)
    }

    pub(super) fn snapshot(&self, stream_id: &str) -> Vec<Value> {
        self.streams
            .get(stream_id)
            .map(|entry| entry.history.clone())
            .unwrap_or_default()
    }

    /// 提交一轮已完成的对话历史；超限时先 LRU 淘汰其他槽位，若单槽仍超限或全局内存紧张，
    /// 则整槽清空（绝不做会破坏工具调用配对的半截截断），下次续轮自动回 `previous_response_not_found`。
    pub(super) fn commit(
        &mut self,
        stream_id: &str,
        mut committed: Vec<Value>,
        input_items: Vec<Value>,
        output: Option<Vec<Value>>,
        response_id: Option<String>,
    ) -> CommitOutcome {
        committed.extend(input_items);
        if let Some(output) = output {
            committed.extend(output);
        }
        let new_bytes = estimate_items_bytes(&committed);
        let old_bytes = self
            .streams
            .get(stream_id)
            .map(|entry| entry.bytes)
            .unwrap_or(0);

        if committed.len() > self.max_items_per_stream || new_bytes > self.max_bytes {
            self.remove_stream(stream_id);
            logging::verbose(
                "[ResponsesWS]",
                &format!(
                    "stream={stream_id} 历史超出单流上限（items={}, bytes={}），已清空缓存，下轮将引导客户端重发完整上下文",
                    committed.len(),
                    new_bytes,
                ),
            );
            return CommitOutcome::Evicted;
        }

        while !self.streams.contains_key(stream_id) && self.streams.len() >= self.max_streams {
            if !self.evict_lru_other(stream_id) {
                break;
            }
        }
        while self
            .total_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes)
            > self.max_bytes
        {
            if !self.evict_lru_other(stream_id) {
                break;
            }
        }

        loop {
            let projected = self
                .total_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            if projected > self.max_bytes {
                self.remove_stream(stream_id);
                return CommitOutcome::Evicted;
            }
            if self.memory.resize(projected).is_ok() {
                self.tick = self.tick.saturating_add(1);
                let items = committed.len();
                let last_response_id = response_id.or_else(|| {
                    self.streams
                        .get(stream_id)
                        .and_then(|entry| entry.last_response_id.clone())
                });
                self.streams.insert(
                    stream_id.to_string(),
                    StreamState {
                        history: committed,
                        bytes: new_bytes,
                        last_response_id,
                        last_used: self.tick,
                    },
                );
                self.total_bytes = projected;
                return CommitOutcome::Stored {
                    items,
                    bytes: new_bytes,
                };
            }
            // 全局运行内存紧张：先淘汰本连接内其它最久未用的槽位再重试。
            if !self.evict_lru_other(stream_id) {
                self.remove_stream(stream_id);
                logging::verbose(
                    "[ResponsesWS]",
                    &format!("stream={stream_id} 全局内存预算不足，已释放该流历史缓存"),
                );
                return CommitOutcome::Evicted;
            }
        }
    }

    pub(super) fn last_response_id(&self, stream_id: &str) -> Option<&str> {
        self.streams
            .get(stream_id)
            .and_then(|entry| entry.last_response_id.as_deref())
    }

    #[cfg(test)]
    pub(super) fn stream_count(&self) -> usize {
        self.streams.len()
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    fn remove_stream(&mut self, stream_id: &str) {
        if let Some(removed) = self.streams.remove(stream_id) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            let _ = self.memory.resize(self.total_bytes);
        }
    }

    fn evict_lru_other(&mut self, keep_stream_id: &str) -> bool {
        let candidate = self
            .streams
            .iter()
            .filter(|(id, _)| id.as_str() != keep_stream_id)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(id, _)| id.clone());
        let Some(victim) = candidate else {
            return false;
        };
        if let Some(removed) = self.streams.remove(&victim) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            let _ = self.memory.resize(self.total_bytes);
            logging::verbose(
                "[ResponsesWS]",
                &format!("历史槽位淘汰 stream={victim} freed_bytes={}", removed.bytes),
            );
            return true;
        }
        false
    }
}

fn estimate_items_bytes(items: &[Value]) -> usize {
    items
        .iter()
        .map(|item| serde_json::to_vec(item).map(|bytes| bytes.len()).unwrap_or(0))
        .fold(0usize, usize::saturating_add)
}

/// 从请求里取 `stream_id`。
pub(super) fn stream_id_of(payload: &Value) -> &str {
    payload
        .get("stream_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .unwrap_or(DEFAULT_STREAM_ID)
}

/// 把 Responses 的 `input`（字符串 / 数组 / 单个对象）追加成项数组。
///
/// 与 `core::protocol::responses::messages_from_input` 接受的三种形状对齐：
/// 字符串视为一条 user 消息，数组逐项展开，单个对象直接入列。
pub(super) fn append_input(items: &mut Vec<Value>, input: Option<&Value>) {
    let Some(input) = input else {
        return;
    };
    if let Some(text) = input.as_str() {
        items.push(json!({ "role": "user", "content": text }));
        return;
    }
    if let Some(array) = input.as_array() {
        items.extend(array.iter().cloned());
        return;
    }
    if input.is_object() {
        items.push(input.clone());
    }
}

/// 从事件里记下这一轮的 response id 与最终 output。
///
/// 只认 `response.completed` / `response.incomplete`：`response.created` 之后
/// 的失败、流中断都不算可续的回合 —— 这时把 id 记下来，下一轮会通过校验，
/// 但历史里只有输入没有输出，模型看到的是残缺对话。
pub(super) fn observe_event(
    value: &Value,
    response_id: &mut Option<String>,
    output: &mut Option<Vec<Value>>,
    commit: &mut bool,
) {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or_default();
    if !matches!(kind, "response.completed" | "response.incomplete") {
        return;
    }
    *commit = true;
    if let Some(id) = value.pointer("/response/id").and_then(Value::as_str) {
        *response_id = Some(id.to_string());
    }
    if let Some(items) = value.pointer("/response/output").and_then(Value::as_array) {
        *output = Some(items.clone());
    }
}
