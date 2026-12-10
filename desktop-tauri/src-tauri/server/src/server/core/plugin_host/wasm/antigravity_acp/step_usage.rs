//! 只读读取 `agy` 本地会话 SQLite 库（`antigravity-cli/conversations/<session_id>.db`），
//! 从 `gen_metadata` / `steps` 的 Protobuf 字段提取单步真实 Token 用量（输入、输出、思考、缓存读写）。
//!
//! 意义：ACP 协议只在整个 `session/prompt` 结束时给一次整轮累计值，导致多步工具调用时中间步全部记 0 Token、
//! 最后一步一次性汇总；接入单步真实用量后，每一步工具调用都能精准计费，并与本机采集去重对齐。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

const MODEL_STEP_TYPE: i64 = 15;
const STEP_STATUS_DONE: i64 = 3;
const POLL_MAX_WAIT: Duration = Duration::from_millis(450);
const POLL_STEP: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StepUsage {
    pub uncached_input: i64,
    pub output: i64,
    pub cache_write: i64,
    pub cache_read: i64,
    pub thinking: i64,
}

impl StepUsage {
    pub(super) fn is_non_zero(&self) -> bool {
        self.uncached_input > 0
            || self.output > 0
            || self.cache_write > 0
            || self.cache_read > 0
            || self.thinking > 0
    }

    pub(super) fn add_assign(&mut self, other: StepUsage) {
        self.uncached_input = self.uncached_input.saturating_add(other.uncached_input);
        self.output = self.output.saturating_add(other.output);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.thinking = self.thinking.saturating_add(other.thinking);
    }

    pub(super) fn to_openai_usage(&self) -> Option<Value> {
        if !self.is_non_zero() {
            return None;
        }
        let prompt_tokens = self
            .uncached_input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write);
        let completion_tokens = self.output.max(self.thinking);
        if prompt_tokens == 0 && completion_tokens == 0 {
            return None;
        }
        let mut out = json!({
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens.saturating_add(completion_tokens),
        });
        if self.cache_read > 0 {
            out["prompt_tokens_details"] = json!({ "cached_tokens": self.cache_read });
        }
        if self.cache_write > 0 {
            out["cache_creation_input_tokens"] = json!(self.cache_write);
        }
        if self.thinking > 0 {
            out["completion_tokens_details"] = json!({ "reasoning_tokens": self.thinking });
        }
        Some(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsageSource {
    Unknown,
    GenMetadata,
    Steps,
}

#[derive(Clone, Debug)]
pub(super) struct UsageCursor {
    source: UsageSource,
    step_idx: i64,
    gen_idx: i64,
    /// 当前整轮 `session/prompt` 已经上报出去的累计用量（用于在最终回退 ACP 总量时扣减，防止重复计费）。
    pub reported_in_prompt: StepUsage,
}

impl Default for UsageCursor {
    fn default() -> Self {
        Self {
            source: UsageSource::Unknown,
            step_idx: -1,
            gen_idx: -1,
            reported_in_prompt: StepUsage::default(),
        }
    }
}

pub(super) fn session_db_path(gemini_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty()
        || session_id.len() > 128
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        || session_id.starts_with('.')
    {
        return None;
    }
    Some(
        gemini_dir
            .join("antigravity-cli")
            .join("conversations")
            .join(format!("{session_id}.db")),
    )
}

/// 在发送本轮 `session/prompt` 前拍下当前会话库的游标快照。
pub(super) fn snapshot_cursor(gemini_dir: &Path, session_id: &str) -> UsageCursor {
    let Some(path) = session_db_path(gemini_dir, session_id) else {
        return UsageCursor::default();
    };
    if !path.is_file() {
        return UsageCursor::default();
    }
    with_readonly_db(&path, |conn| {
        let gen_idx = query_max_gen_idx(conn);
        let step_idx = query_max_step_idx(conn);
        let cursor = match (gen_idx, step_idx) {
            (Some(g), None) => UsageCursor {
                source: UsageSource::GenMetadata,
                step_idx: -1,
                gen_idx: g,
                reported_in_prompt: StepUsage::default(),
            },
            (Some(g), Some(s)) => UsageCursor {
                source: UsageSource::Unknown,
                step_idx: s,
                gen_idx: g,
                reported_in_prompt: StepUsage::default(),
            },
            (None, Some(s)) => UsageCursor {
                source: UsageSource::Steps,
                step_idx: s,
                gen_idx: -1,
                reported_in_prompt: StepUsage::default(),
            },
            (None, None) => UsageCursor::default(),
        };
        Some(cursor)
    })
    .unwrap_or_default()
}

/// 异步短轮询读取游标之后新提交的模型单步用量，并自动推进游标与本轮已上报累计值。
pub(super) async fn collect_delta_usage(
    gemini_dir: &Path,
    session_id: &str,
    cursor: &mut UsageCursor,
) -> Option<StepUsage> {
    let path = session_db_path(gemini_dir, session_id)?;
    let deadline = Instant::now() + POLL_MAX_WAIT;
    loop {
        let path_clone = path.clone();
        let cur_snapshot = cursor.clone();
        let read_res = tokio::task::spawn_blocking(move || read_delta_sync(&path_clone, cur_snapshot))
            .await
            .ok()
            .flatten();
        if let Some((delta, next_cursor)) = read_res {
            if delta.is_non_zero() {
                *cursor = next_cursor;
                cursor.reported_in_prompt.add_assign(delta);
                return Some(delta);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(POLL_STEP).await;
    }
}

/// 当未能从本地会话库读出当前步用量时，使用 ACP 最终 `usage` 减去本轮已上报过的累计值作为兜底，绝不重复计费。
pub(super) fn fallback_remaining_acp_usage(
    acp_usage: &Value,
    reported: StepUsage,
) -> Option<Value> {
    let obj = acp_usage.as_object()?;
    let input = obj
        .get("inputTokens")
        .or_else(|| obj.get("input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let cached = obj
        .get("cachedReadTokens")
        .or_else(|| obj.get("cached_read_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let output = obj
        .get("outputTokens")
        .or_else(|| obj.get("output_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let thought = obj
        .get("thoughtTokens")
        .or_else(|| obj.get("thought_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);

    let total_prompt = input.saturating_add(cached);
    let reported_prompt = reported
        .uncached_input
        .saturating_add(reported.cache_read)
        .saturating_add(reported.cache_write);
    let rem_prompt = total_prompt.saturating_sub(reported_prompt);
    let rem_cached = cached.saturating_sub(reported.cache_read).min(rem_prompt);
    let rem_output = output
        .max(thought)
        .saturating_sub(reported.output.max(reported.thinking));
    let rem_thought = thought.saturating_sub(reported.thinking).min(rem_output);

    if rem_prompt == 0 && rem_output == 0 {
        return None;
    }
    let mut out = json!({
        "prompt_tokens": rem_prompt,
        "completion_tokens": rem_output,
        "total_tokens": rem_prompt.saturating_add(rem_output),
    });
    if rem_cached > 0 {
        out["prompt_tokens_details"] = json!({ "cached_tokens": rem_cached });
    }
    if rem_thought > 0 {
        out["completion_tokens_details"] = json!({ "reasoning_tokens": rem_thought });
    }
    Some(out)
}

fn read_delta_sync(path: &Path, cursor: UsageCursor) -> Option<(StepUsage, UsageCursor)> {
    if !path.is_file() {
        return None;
    }
    with_readonly_db(path, |conn| {
        let mut cursor = cursor.clone();
        if cursor.source != UsageSource::Steps {
            if let Some(rows) = query_gen_rows_after(conn, cursor.gen_idx) {
                let mut sum = StepUsage::default();
                let mut max_idx = cursor.gen_idx;
                let mut found_billed = false;
                for (idx, blob) in rows {
                    if let Some(u) = decode_generation_usage(&blob) {
                        if u.is_non_zero() {
                            sum.add_assign(u);
                            max_idx = max_idx.max(idx);
                            found_billed = true;
                        }
                    }
                }
                if found_billed {
                    cursor.source = UsageSource::GenMetadata;
                    cursor.gen_idx = max_idx;
                    return Some((sum, cursor));
                }
                if cursor.source == UsageSource::GenMetadata {
                    return None;
                }
            } else if cursor.source == UsageSource::GenMetadata {
                return None;
            }
        }

        let rows = query_step_rows_after(conn, cursor.step_idx)?;
        let mut sum = StepUsage::default();
        let mut max_idx = cursor.step_idx;
        let mut found = false;
        for (idx, blob) in rows {
            if let Some(u) = decode_step_usage(&blob) {
                if u.is_non_zero() {
                    sum.add_assign(u);
                    max_idx = max_idx.max(idx);
                    found = true;
                }
            }
        }
        if found {
            cursor.source = UsageSource::Steps;
            cursor.step_idx = max_idx;
            Some((sum, cursor))
        } else {
            None
        }
    })
}

fn is_checkpointed_wal(path: &Path) -> bool {
    let base = path.as_os_str();
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut side = base.to_os_string();
        side.push(suffix);
        if Path::new(&side).exists() {
            return false;
        }
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 20];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    header[18] == 2 && header[19] == 2
}

fn with_readonly_db<T>(path: &Path, mut f: impl FnMut(&Connection) -> Option<T>) -> Option<T> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if is_checkpointed_wal(path) {
        if let Ok(url) = url::Url::from_file_path(path) {
            let uri = format!("{url}?immutable=1");
            if let Ok(conn) = Connection::open_with_flags(&uri, flags | OpenFlags::SQLITE_OPEN_URI)
            {
                let res = f(&conn);
                drop(conn);
                let mut wal = path.as_os_str().to_os_string();
                wal.push("-wal");
                if !Path::new(&wal).exists() {
                    return res;
                }
            }
        }
    }
    let conn = Connection::open_with_flags(path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(50));
    f(&conn)
}

fn query_max_gen_idx(conn: &Connection) -> Option<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(idx), -1) FROM gen_metadata",
        [],
        |row| row.get::<_, i64>(0),
    )
    .ok()
}

fn query_max_step_idx(conn: &Connection) -> Option<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(idx), -1) FROM steps WHERE step_type = ?1 AND status = ?2",
        rusqlite::params![MODEL_STEP_TYPE, STEP_STATUS_DONE],
        |row| row.get::<_, i64>(0),
    )
    .ok()
}

fn query_gen_rows_after(conn: &Connection, after: i64) -> Option<Vec<(i64, Vec<u8>)>> {
    let mut stmt = conn
        .prepare("SELECT idx, data FROM gen_metadata WHERE idx > ?1 ORDER BY idx ASC")
        .ok()?;
    let rows = stmt
        .query_map(rusqlite::params![after], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .ok()?;
    Some(rows.filter_map(Result::ok).collect())
}

fn query_step_rows_after(conn: &Connection, after: i64) -> Option<Vec<(i64, Vec<u8>)>> {
    let mut stmt = conn
        .prepare(
            "SELECT idx, metadata FROM steps WHERE step_type = ?1 AND status = ?2 AND idx > ?3 ORDER BY idx ASC",
        )
        .ok()?;
    let rows = stmt
        .query_map(
            rusqlite::params![MODEL_STEP_TYPE, STEP_STATUS_DONE, after],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .ok()?;
    Some(rows.filter_map(Result::ok).collect())
}

// ─── 最小化 Protobuf 解析（仅读字段号与 varint / length-delimited）────

fn read_varint(buf: &[u8], at: usize) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for i in 0..10 {
        let b = *buf.get(at + i)?;
        val |= u64::from(b & 0x7f).checked_shl(shift)?;
        if (b & 0x80) == 0 {
            return Some((val, at + i + 1));
        }
        shift += 7;
    }
    None
}

fn walk_pb<'a>(
    buf: &'a [u8],
    mut f: impl FnMut(u64, u64, u64, &'a [u8]),
) -> bool {
    let mut at = 0usize;
    while at < buf.len() {
        let Some((tag, next)) = read_varint(buf, at) else {
            return false;
        };
        if tag < 8 {
            return false;
        }
        at = next;
        let field = tag >> 3;
        let wire = tag & 0x07;
        match wire {
            0 => {
                let Some((v, n)) = read_varint(buf, at) else {
                    return false;
                };
                at = n;
                f(field, wire, v, &[]);
            }
            2 => {
                let Some((len, n)) = read_varint(buf, at) else {
                    return false;
                };
                let Ok(len) = usize::try_from(len) else {
                    return false;
                };
                if n.checked_add(len).is_none_or(|end| end > buf.len()) {
                    return false;
                }
                f(field, wire, 0, &buf[n..n + len]);
                at = n + len;
            }
            1 => {
                if at.checked_add(8).is_none_or(|end| end > buf.len()) {
                    return false;
                }
                at += 8;
            }
            5 => {
                if at.checked_add(4).is_none_or(|end| end > buf.len()) {
                    return false;
                }
                at += 4;
            }
            _ => return false,
        }
    }
    true
}

fn decode_usage_msg(buf: &[u8]) -> Option<StepUsage> {
    let mut u = StepUsage::default();
    let ok = walk_pb(buf, |field, wire, val, _| {
        if wire != 0 {
            return;
        }
        let n = i64::try_from(val).unwrap_or(0).max(0);
        match field {
            2 => u.uncached_input = n,
            3 => u.output = n,
            4 => u.cache_write = n,
            5 => u.cache_read = n,
            9 => u.thinking = n,
            _ => {}
        }
    });
    ok.then_some(u)
}

pub(super) fn decode_step_usage(metadata: &[u8]) -> Option<StepUsage> {
    let mut found = None;
    let ok = walk_pb(metadata, |field, wire, _, bytes| {
        if field == 9 && wire == 2 {
            found = decode_usage_msg(bytes);
        }
    });
    if ok { found } else { None }
}

pub(super) fn decode_generation_usage(data: &[u8]) -> Option<StepUsage> {
    let mut found = None;
    let mut valid = true;
    let ok = walk_pb(data, |field, wire, _, chat| {
        if field != 1 || wire != 2 {
            return;
        }
        let sub_ok = walk_pb(chat, |sub_field, sub_wire, _, bytes| {
            if sub_field == 4 && sub_wire == 2 {
                match decode_usage_msg(bytes) {
                    Some(u) => found = Some(u),
                    None => valid = false,
                }
            }
        });
        if !sub_ok {
            valid = false;
        }
    });
    if ok && valid { found } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_varint(field: u64, v: u64, out: &mut Vec<u8>) {
        encode_varint(field << 3, out);
        encode_varint(v, out);
    }

    fn pb_bytes(field: u64, data: &[u8], out: &mut Vec<u8>) {
        encode_varint((field << 3) | 2, out);
        encode_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    #[test]
    fn decodes_gen_metadata_and_step_usage_protobuf() {
        let mut usage = Vec::new();
        pb_varint(2, 1200, &mut usage); // uncached input
        pb_varint(3, 350, &mut usage); // output
        pb_varint(4, 50, &mut usage); // cache write
        pb_varint(5, 8000, &mut usage); // cache read
        pb_varint(9, 120, &mut usage); // thinking

        let mut step_meta = Vec::new();
        pb_bytes(9, &usage, &mut step_meta);
        let parsed_step = decode_step_usage(&step_meta).expect("step usage");
        assert_eq!(parsed_step.uncached_input, 1200);
        assert_eq!(parsed_step.output, 350);
        assert_eq!(parsed_step.cache_write, 50);
        assert_eq!(parsed_step.cache_read, 8000);
        assert_eq!(parsed_step.thinking, 120);

        let mut chat = Vec::new();
        pb_bytes(4, &usage, &mut chat);
        let mut gen_data = Vec::new();
        pb_bytes(1, &chat, &mut gen_data);
        let parsed_gen = decode_generation_usage(&gen_data).expect("gen usage");
        assert_eq!(parsed_gen, parsed_step);

        let openai = parsed_gen.to_openai_usage().expect("openai usage");
        assert_eq!(openai["prompt_tokens"], 9250);
        assert_eq!(openai["completion_tokens"], 350);
        assert_eq!(openai["prompt_tokens_details"]["cached_tokens"], 8000);
        assert_eq!(openai["cache_creation_input_tokens"], 50);
        assert_eq!(openai["completion_tokens_details"]["reasoning_tokens"], 120);
    }

    #[test]
    fn subtracts_already_reported_step_usage_in_fallback() {
        let reported = StepUsage {
            uncached_input: 1000,
            output: 200,
            cache_write: 0,
            cache_read: 4000,
            thinking: 50,
        };
        let acp_total = json!({
            "inputTokens": 1500,
            "cachedReadTokens": 9000,
            "outputTokens": 500,
            "thoughtTokens": 120,
        });
        let rem = fallback_remaining_acp_usage(&acp_total, reported).expect("remaining");
        assert_eq!(rem["prompt_tokens"], 5500);
        assert_eq!(rem["completion_tokens"], 300);
        assert_eq!(rem["prompt_tokens_details"]["cached_tokens"], 5000);
        assert_eq!(rem["completion_tokens_details"]["reasoning_tokens"], 70);
    }
}
