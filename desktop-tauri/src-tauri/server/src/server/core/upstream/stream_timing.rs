//! 流式响应内容首字与生成速度采样（跨协议统一口径）。
//!
//! ── 为什么单独做一个轻量采样器 ─────────────────────────────────
//! 仅靠「收到首个 HTTP 字节（TTFB）」和「总耗时」计算速度有四类系统性偏差：
//!   1. 协议空壳与心跳：Anthropic `message_start`、Responses `response.created`、
//!      Chat 空 role 帧、`: keepalive` 注释都会提前锁死首响，把等待算进吐字时间；
//!   2. 非流式与假流式突发：上游缓冲突发（等 8 秒后 0.2 秒一次性吐完）会算出
//!      数千 tok/s 的传输突发，而不是模型真实解码速度；
//!   3. 隐藏/摘要思考：OpenAI Responses 加密思考或摘要、Claude `redacted_thinking`
//!      在正文前消耗大量思考 token 却未按真实节奏流式输出，计入输出会严重虚高；
//!   4. 尾部收尾延迟：部分上游（如结算/统计回传）在最后一个内容分片之后仍会等待
//!      数秒才关闭连接，用连接结束时刻作终点会把尾部等待算进生成时间。
//!
//! 本模块在透传或聚合流式字节时以零修改、有界内存的方式提取内容时间线，
//! 统一服务于请求日志的「首字」与「速度」读数。

use serde_json::Value;

use crate::server::logging;

/// 最多扫描的流式字节数（16 MiB），超限后停止解析，避免极端大响应占用过多 CPU。
const MAX_SCAN_BYTES: usize = 16 * 1024 * 1024;
/// 单个未完结 SSE 事件缓冲上限（1 MiB），防止异常无换行流造成内存膨胀。
const MAX_EVENT_BYTES: usize = 1024 * 1024;
/// 最多记录的流速采样点（按不同毫秒聚合），覆盖常规长流且内存严格有界。
const MAX_FLOW_MARKS: usize = 65_536;

/// 有效测速门槛（综合 cc-switch / magpie / dsh-Go 实践）：
/// - 至少 20 个有效输出 token（过滤简单应答与微型工具调用）；
/// - 至少 200ms 有效吐字窗口（过滤单包/双包网络抖动）；
/// - 最高不超过 10,000 tok/s（放行 Cerebras 等超快硬件，拦截异常突发）。
pub const MIN_DECODE_TOKENS: i64 = 20;
pub const MIN_DECODE_MS: i64 = 200;
pub const MAX_DECODE_TPS: i64 = 10_000;

/// 缓冲突发拦截常量（口径同 magpie）：
/// - 中间 80% 内容流出跨度不足解码窗口的 1/4 → 上游先憋后突发；
/// - 解码窗口不足 1 秒且前置等待超过窗口 4 倍 → 长时间静默后瞬间吐完；
/// - 正文速率超过可见思考速率 20 倍 → 正文被缓冲后集中释放。
const HELD_SHARE: i64 = 4;
const HELD_WINDOW_MS: i64 = 1_000;
const THINK_PACE: i64 = 20;

/// 可见思考流式节奏门槛：至少持续 200ms 才视为按真实生成节奏逐帧流出的思考。
const MIN_VISIBLE_REASONING_MS: i64 = 200;

/// 单条流结束后的紧凑计时摘要（不含采样数组，低开销挂入遥测快照）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamTimingSummary {
    /// 确认观测到 SSE 文本流（纯 JSON 响应为 false）。
    pub is_stream: bool,
    /// 首个真实内容事件（正文 / 思考 / 工具调用）的绝对时刻（毫秒）。
    pub first_content_at: Option<i64>,
    /// 首个可见非思考正文事件的绝对时刻（毫秒）。
    pub first_text_at: Option<i64>,
    /// 首个可见思考事件的绝对时刻（毫秒）。
    pub first_reasoning_at: Option<i64>,
    /// 最后一个可见思考事件的绝对时刻（毫秒）。
    pub last_reasoning_at: Option<i64>,
    /// 最后一个真实内容事件的绝对时刻（毫秒）。
    pub last_content_at: Option<i64>,
    /// 流中是否出现隐藏/加密思考（如 `redacted_thinking` / `encrypted_content`）。
    pub reasoning_hidden: bool,
    /// 从 `first_content_at` 起算的中间 80% 内容流出跨度（放大回 100%；0 表示未采样或已截断）。
    pub flow_from_content_ms: i64,
    /// 从 `first_text_at` 起算的中间 80% 内容流出跨度（0 表示未采样或已截断）。
    pub flow_from_text_ms: i64,
    /// 是否因超限而提前停止采样（此时 `last_content_at` 不再完整，回落到请求结束时刻）。
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug)]
struct FlowMark {
    at: i64,
    sum: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct EventKind {
    content: bool,
    text: bool,
    reasoning: bool,
    hidden: bool,
}

/// 逐 chunk 旁路观察 SSE 字节流，记录真实内容首字、尾字与内容流出节奏。
#[derive(Debug, Default)]
pub struct StreamTimingTracker {
    off: bool,
    began: bool,
    is_stream: bool,
    truncated: bool,
    read_bytes: usize,
    pending: Vec<u8>,
    first_content_at: Option<i64>,
    first_text_at: Option<i64>,
    first_reasoning_at: Option<i64>,
    last_reasoning_at: Option<i64>,
    last_content_at: Option<i64>,
    reasoning_hidden: bool,
    flow: Vec<FlowMark>,
    flow_sum: usize,
}

impl StreamTimingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一段流式字节；若本次**首次**观测到真实内容，返回其时刻（毫秒）。
    pub fn feed(&mut self, chunk: &[u8]) -> Option<i64> {
        self.feed_at(chunk, logging::now_ms())
    }

    /// 带显式时间戳的喂入入口（便于单测确定性验证）。
    pub fn feed_at(&mut self, chunk: &[u8], now_ms: i64) -> Option<i64> {
        if self.off || chunk.is_empty() {
            return None;
        }
        if !self.began {
            let trimmed = trim_leading_ws(chunk);
            if trimmed.is_empty() {
                return None;
            }
            if matches!(trimmed[0], b'{' | b'[') {
                // 非流式 JSON 响应，直接关闭采样。
                self.off = true;
                return None;
            }
            self.began = true;
            self.is_stream = true;
        }
        self.read_bytes = self.read_bytes.saturating_add(chunk.len());
        if self.read_bytes > MAX_SCAN_BYTES {
            self.off = true;
            self.truncated = true;
            self.pending.clear();
            self.flow.clear();
            return None;
        }
        self.pending.extend_from_slice(chunk);
        if self.pending.len() > MAX_EVENT_BYTES {
            self.off = true;
            self.truncated = true;
            self.pending.clear();
            self.flow.clear();
            return None;
        }

        let mut newly_recorded_first = None;
        while let Some(end) = find_event_end(&self.pending) {
            let event = self.pending[..end].to_vec();
            self.pending.drain(..end);
            if let Some(first) = self.consume_event(&event, now_ms) {
                if newly_recorded_first.is_none() {
                    newly_recorded_first = Some(first);
                }
            }
        }
        if self.pending.is_empty() && self.pending.capacity() > 16 * 1024 {
            self.pending = Vec::new();
        }
        newly_recorded_first
    }

    /// 流结束时收口，处理末尾可能缺少空行的残余事件并产出摘要。
    pub fn finish(self) -> StreamTimingSummary {
        self.finish_at(logging::now_ms())
    }

    /// 带显式时间戳的收口入口。
    pub fn finish_at(mut self, now_ms: i64) -> StreamTimingSummary {
        if !self.off && !self.pending.is_empty() {
            let tail = std::mem::take(&mut self.pending);
            let _ = self.consume_event(&tail, now_ms);
        }
        let flow_from_content_ms = self
            .first_content_at
            .map(|from| self.flow_ms(from))
            .unwrap_or(0);
        let flow_from_text_ms = self
            .first_text_at
            .map(|from| self.flow_ms(from))
            .unwrap_or(0);
        StreamTimingSummary {
            is_stream: self.is_stream,
            first_content_at: self.first_content_at,
            first_text_at: self.first_text_at,
            first_reasoning_at: self.first_reasoning_at,
            last_reasoning_at: self.last_reasoning_at,
            last_content_at: self.last_content_at,
            reasoning_hidden: self.reasoning_hidden,
            flow_from_content_ms,
            flow_from_text_ms,
            truncated: self.truncated,
        }
    }

    fn consume_event(&mut self, ev: &[u8], now_ms: i64) -> Option<i64> {
        let kind = classify_event(ev);
        if kind.hidden {
            self.reasoning_hidden = true;
        }
        if kind.reasoning {
            if self.first_reasoning_at.is_none() {
                self.first_reasoning_at = Some(now_ms);
            }
            self.last_reasoning_at = Some(now_ms);
        }
        if !kind.content && !kind.text {
            return None;
        }
        let mut newly_first = None;
        if self.first_content_at.is_none() {
            self.first_content_at = Some(now_ms);
            newly_first = Some(now_ms);
        }
        if kind.text && self.first_text_at.is_none() {
            self.first_text_at = Some(now_ms);
        }
        self.last_content_at = Some(now_ms);
        self.mark_flow(now_ms, ev.len());
        newly_first
    }

    fn mark_flow(&mut self, at: i64, bytes: usize) {
        if self.truncated {
            return;
        }
        self.flow_sum = self.flow_sum.saturating_add(bytes);
        if let Some(last) = self.flow.last_mut() {
            if last.at == at {
                last.sum = self.flow_sum;
                return;
            }
        }
        if self.flow.len() >= MAX_FLOW_MARKS {
            self.truncated = true;
            self.flow.clear();
            return;
        }
        self.flow.push(FlowMark {
            at,
            sum: self.flow_sum,
        });
    }

    /// 计算从 `from_at` 起算的内容流出跨度：取 10%~90% 内容字节到达的时间差，按 10/8 还原。
    fn flow_ms(&self, from_at: i64) -> i64 {
        if self.truncated || self.flow.is_empty() {
            return 0;
        }
        let mut base = 0usize;
        for mark in &self.flow {
            if mark.at >= from_at {
                break;
            }
            base = mark.sum;
        }
        let total = self.flow_sum.saturating_sub(base);
        if total == 0 {
            return 0;
        }
        let at_share = |share: usize| -> i64 {
            let target = total.saturating_mul(share);
            for mark in &self.flow {
                if mark.at >= from_at && mark.sum.saturating_sub(base).saturating_mul(100) >= target
                {
                    return mark.at;
                }
            }
            self.flow.last().map(|mark| mark.at).unwrap_or(from_at)
        };
        let span = at_share(90).saturating_sub(at_share(10)).max(0);
        ((span.saturating_mul(10)) / 8).max(1)
    }
}

/// 根据流式采样摘要与用量计算有效 `(decode_tokens, decode_ms)`。
///
/// 返回 `None` 表示本次请求不具备可靠测速条件（非流式、输出过少、窗口过短、
/// 缓冲突发或含无法剥离的隐藏思考），调用方应落空而非用总耗时凑数。
pub fn compute_decode_metrics(
    completion_tokens: i64,
    reasoning_tokens: i64,
    started_at: i64,
    attempt_started_at: Option<i64>,
    finished_at: i64,
    protocol: &str,
    summary: &StreamTimingSummary,
) -> Option<(i64, i64)> {
    if !summary.is_stream || completion_tokens <= 0 {
        return None;
    }
    let first_content_at = summary.first_content_at?;
    let end_at = if summary.truncated {
        finished_at
    } else {
        summary
            .last_content_at
            .unwrap_or(finished_at)
            .min(finished_at)
    };
    let reasoning = reasoning_tokens.max(0);
    let visible_reasoning_protocol = !matches!(protocol, "responses" | "gemini");
    let paced_visible_reasoning = visible_reasoning_protocol
        && !summary.reasoning_hidden
        && summary.first_reasoning_at == Some(first_content_at)
        && summary
            .first_reasoning_at
            .zip(summary.last_reasoning_at)
            .is_some_and(|(first, last)| last.saturating_sub(first) >= MIN_VISIBLE_REASONING_MS);

    let (tokens, start_at, flow_ms, excluded_reasoning) = if summary.reasoning_hidden {
        if reasoning > 0 {
            let first_text_at = summary.first_text_at?;
            (
                completion_tokens.saturating_sub(reasoning),
                first_text_at,
                summary.flow_from_text_ms,
                true,
            )
        } else {
            // 存在加密/隐藏思考但上游未单报思考 token（例如 Claude redacted_thinking），
            // 输出总量混入了首字前生成的思考内容，不能用于测速。
            return None;
        }
    } else if reasoning > 0 {
        if paced_visible_reasoning {
            (
                completion_tokens,
                first_content_at,
                summary.flow_from_content_ms,
                false,
            )
        } else if let Some(first_text_at) = summary.first_text_at {
            (
                completion_tokens.saturating_sub(reasoning),
                first_text_at,
                summary.flow_from_text_ms,
                true,
            )
        } else {
            return None;
        }
    } else {
        (
            completion_tokens,
            first_content_at,
            summary.flow_from_content_ms,
            false,
        )
    };

    if tokens < MIN_DECODE_TOKENS {
        return None;
    }
    let decode_ms = end_at.saturating_sub(start_at);
    if decode_ms < MIN_DECODE_MS {
        return None;
    }
    if i128::from(tokens) * 1000 > i128::from(MAX_DECODE_TPS) * i128::from(decode_ms) {
        return None;
    }
    // 缓冲突发拦截 1：内容实际流出跨度不到窗口的 1/4。
    if flow_ms > 0 && flow_ms.saturating_mul(HELD_SHARE) < decode_ms {
        return None;
    }
    // 缓冲突发拦截 2：窗口不足 1 秒且前置等待超过窗口 4 倍（排除重试耗时，取承载轮起点）。
    let wait_origin = attempt_started_at
        .filter(|at| *at >= started_at && *at <= start_at)
        .unwrap_or(started_at);
    let wait_ms = start_at.saturating_sub(wait_origin).max(0);
    if decode_ms < HELD_WINDOW_MS && wait_ms > decode_ms.saturating_mul(HELD_SHARE) {
        return None;
    }
    // 缓冲突发拦截 3：剔除思考后，正文速率超过可见思考速率 20 倍说明正文是被憋完后突发放行的。
    if excluded_reasoning && reasoning > 0 {
        let think_ms = start_at.saturating_sub(first_content_at).max(0);
        if think_ms > 0
            && i128::from(tokens) * i128::from(think_ms)
                > i128::from(THINK_PACE) * i128::from(reasoning) * i128::from(decode_ms)
        {
            return None;
        }
    }

    Some((tokens, decode_ms))
}

fn trim_leading_ws(bytes: &[u8]) -> &[u8] {
    let offset = bytes
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        .unwrap_or(bytes.len());
    &bytes[offset..]
}

fn find_event_end(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == b'\n' {
            if i + 1 < buf.len() && buf[i + 1] == b'\n' {
                return Some(i + 2);
            }
            if i + 2 < buf.len() && buf[i + 1] == b'\r' && buf[i + 2] == b'\n' {
                return Some(i + 3);
            }
        }
        i += 1;
    }
    None
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|window| window == needle)
}

fn may_carry_content_or_hidden(data: &[u8]) -> bool {
    contains_bytes(data, b"delta")
        || contains_bytes(data, b"\"parts\"")
        || contains_bytes(data, b"content_block_start")
        || contains_bytes(data, b"output_item.added")
        || contains_bytes(data, b"output_item.done")
        || contains_bytes(data, b"encrypted_content")
        || contains_bytes(data, b"redacted_thinking")
}

fn non_empty_str(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| !text.is_empty())
}

fn non_empty_json(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(_) => true,
    }
}

fn classify_event(ev: &[u8]) -> EventKind {
    let mut event_name = String::new();
    let mut data = Vec::new();
    let mut has_data = false;
    for raw_line in ev.split(|byte| *byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() || line.starts_with(b":") {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"event:") {
            if let Ok(text) = std::str::from_utf8(rest) {
                event_name = text.trim().to_string();
            }
        } else if let Some(rest) = line.strip_prefix(b"data:") {
            let trimmed = rest.strip_prefix(b" ").unwrap_or(rest);
            if has_data {
                data.push(b'\n');
            }
            has_data = true;
            data.extend_from_slice(trimmed);
        }
    }
    if !has_data {
        return EventKind::default();
    }
    let data_trimmed = trim_leading_ws(&data);
    if data_trimmed.is_empty() || data_trimmed == b"[DONE]" || !may_carry_content_or_hidden(data_trimmed) {
        return EventKind::default();
    }
    let Ok(value) = serde_json::from_slice::<Value>(data_trimmed) else {
        return EventKind::default();
    };
    let mut kind = EventKind::default();
    if non_empty_str(value.pointer("/item/encrypted_content"))
        || value.pointer("/content_block/type").and_then(Value::as_str) == Some("redacted_thinking")
    {
        kind.hidden = true;
    }

    let typ = value
        .get("type")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or(event_name.as_str());

    match typ {
        // Anthropic Messages
        "content_block_delta" => {
            if let Some(delta) = value.get("delta") {
                if delta.get("type").and_then(Value::as_str) == Some("signature_delta") {
                    return kind;
                }
                if non_empty_str(delta.get("text")) {
                    kind.content = true;
                    kind.text = true;
                } else if non_empty_str(delta.get("thinking")) {
                    kind.content = true;
                    kind.reasoning = true;
                } else if non_empty_str(delta.get("partial_json")) {
                    kind.content = true;
                }
            }
            return kind;
        }
        "content_block_start" => {
            if matches!(
                value.pointer("/content_block/type").and_then(Value::as_str),
                Some("tool_use" | "server_tool_use")
            ) {
                kind.content = true;
            }
            return kind;
        }
        // OpenAI Responses
        "response.output_text.delta" | "response.refusal.delta" => {
            if non_empty_json(value.get("delta")) {
                kind.content = true;
                kind.text = true;
            }
            return kind;
        }
        "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
            if non_empty_json(value.get("delta")) {
                kind.content = true;
                kind.reasoning = true;
            }
            return kind;
        }
        "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
            if non_empty_json(value.get("delta")) {
                kind.content = true;
            }
            return kind;
        }
        "response.output_item.added" => {
            if matches!(
                value.pointer("/item/type").and_then(Value::as_str),
                Some("function_call" | "custom_tool_call")
            ) {
                kind.content = true;
            }
            return kind;
        }
        "response.created"
        | "response.in_progress"
        | "response.completed"
        | "response.failed"
        | "response.incomplete"
        | "response.output_item.done"
        | "message_start"
        | "message_delta"
        | "message_stop"
        | "content_block_stop"
        | "ping"
        | "keepalive" => return kind,
        _ => {}
    }

    // OpenAI Chat Completions
    if let Some(choices) = value.get("choices").and_then(Value::as_array) {
        for choice in choices {
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if non_empty_json(delta.get("reasoning_content")) || non_empty_json(delta.get("reasoning")) {
                kind.content = true;
                kind.reasoning = true;
            }
            if non_empty_json(delta.get("content")) || non_empty_json(delta.get("refusal")) {
                kind.content = true;
                kind.text = true;
            }
            if non_empty_json(delta.get("tool_calls")) || non_empty_json(delta.get("function_call")) {
                kind.content = true;
            }
        }
        return kind;
    }

    // Gemini
    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        for candidate in candidates {
            let Some(parts) = candidate.pointer("/content/parts").and_then(Value::as_array) else {
                continue;
            };
            for part in parts {
                let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                if non_empty_str(part.get("text")) {
                    kind.content = true;
                    if is_thought {
                        kind.reasoning = true;
                    } else {
                        kind.text = true;
                    }
                } else if non_empty_json(part.get("functionCall")) {
                    kind.content = true;
                }
            }
        }
    }

    kind
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_skips_metadata_and_measures_real_decode_speed() {
        let mut tracker = StreamTimingTracker::new();
        // t=50ms: message_start & content_block_start(text) 都不算首字
        assert_eq!(
            tracker.feed_at(
                b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
                1050,
            ),
            None
        );
        assert_eq!(
            tracker.feed_at(
                b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
                2000,
            ),
            None
        );
        assert_eq!(
            tracker.feed_at(
                b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                3000,
            ),
            None
        );
        // t=9000ms (相对开始 8s): 首个正文增量到达；之后 6 秒均匀输出 360 token
        assert_eq!(
            tracker.feed_at(
                b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
                9000,
            ),
            Some(9000)
        );
        for step in 1..=60 {
            let at = 9000 + step * 100;
            assert_eq!(
                tracker.feed_at(
                    b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" word\"}}\n\n",
                    at,
                ),
                None
            );
        }
        // t=17000ms: 尾部结算等待 2 秒后才发 message_stop
        let _ = tracker.feed_at(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n", 17000);
        let summary = tracker.finish_at(17000);
        assert!(summary.is_stream);
        assert_eq!(summary.first_content_at, Some(9000));
        assert_eq!(summary.last_content_at, Some(15000));
        // 即使流式段 6s < 总用时 16s 的一半，也应精准算出 360 / 6s = 60 tok/s，并剔除尾部 2s
        let metrics = compute_decode_metrics(360, 0, 1000, Some(1000), 17000, "anthropic", &summary);
        assert_eq!(metrics, Some((360, 6000)));
    }

    #[test]
    fn chat_skips_heartbeat_and_empty_role_delta() {
        let mut tracker = StreamTimingTracker::new();
        assert_eq!(tracker.feed_at(b": waiting for tool validation\n\n", 1200), None);
        assert_eq!(
            tracker.feed_at(
                b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
                1500,
            ),
            None
        );
        assert_eq!(
            tracker.feed_at(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
                3000,
            ),
            Some(3000)
        );
        for step in 1..=20 {
            let _ = tracker.feed_at(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
                3000 + step * 100,
            );
        }
        let _ = tracker.feed_at(b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":100}}\n\ndata: [DONE]\n\n", 6000);
        let summary = tracker.finish_at(6000);
        assert_eq!(summary.first_content_at, Some(3000));
        assert_eq!(summary.last_content_at, Some(5000));
        assert_eq!(
            compute_decode_metrics(100, 0, 1000, None, 6000, "chat_completions", &summary),
            Some((100, 2000))
        );
    }

    #[test]
    fn rejects_held_burst_after_long_wait() {
        let mut tracker = StreamTimingTracker::new();
        // 等待 8.2 秒后在 250ms 内一次性吐出 392 token（经典中转缓冲突发场景）
        assert_eq!(
            tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n", 9200),
            Some(9200)
        );
        let _ = tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"bcdef\"}}]}\n\n", 9450);
        let summary = tracker.finish_at(9500);
        assert_eq!(
            compute_decode_metrics(392, 0, 1000, Some(1000), 9500, "chat_completions", &summary),
            None
        );
    }

    #[test]
    fn rejects_held_burst_by_flow_share() {
        let mut tracker = StreamTimingTracker::new();
        // 首字很快到了，随后静默 4.8 秒，最后 200ms 倾泻 20 个大块
        assert_eq!(
            tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n", 1300),
            Some(1300)
        );
        for step in 0..20 {
            let _ = tracker.feed_at(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"}}]}\n\n",
                6100 + step * 10,
            );
        }
        let summary = tracker.finish_at(6400);
        assert_eq!(
            compute_decode_metrics(500, 0, 1000, Some(1000), 6400, "chat_completions", &summary),
            None
        );
    }

    #[test]
    fn responses_excludes_reasoning_tokens_and_measures_answer() {
        let mut tracker = StreamTimingTracker::new();
        assert_eq!(
            tracker.feed_at(
                b"event: response.created\ndata: {\"type\":\"response.created\"}\n\n",
                1100,
            ),
            None
        );
        assert_eq!(
            tracker.feed_at(
                b"event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking\"}\n\n",
                4000,
            ),
            Some(4000)
        );
        for step in 0..=40 {
            let _ = tracker.feed_at(
                b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ans \"}\n\n",
                8000 + step * 100,
            );
        }
        let summary = tracker.finish_at(12100);
        // 总输出 1500（其中思考 1200，正文 300），正文在 8000..12000ms (4s) 流出 → 75 tok/s
        assert_eq!(
            compute_decode_metrics(1500, 1200, 1000, Some(1000), 12100, "responses", &summary),
            Some((300, 4000))
        );
    }

    #[test]
    fn redacted_thinking_without_reasoning_split_returns_none() {
        let mut tracker = StreamTimingTracker::new();
        let _ = tracker.feed_at(
            b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"redacted_thinking\"}}\n\n",
            5000,
        );
        for step in 0..=15 {
            let _ = tracker.feed_at(
                b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok \"}}\n\n",
                6000 + step * 100,
            );
        }
        let summary = tracker.finish_at(7600);
        assert!(summary.reasoning_hidden);
        assert_eq!(
            compute_decode_metrics(2000, 0, 1000, Some(1000), 7600, "anthropic", &summary),
            None
        );
    }

    #[test]
    fn plain_json_is_marked_non_stream() {
        let mut tracker = StreamTimingTracker::new();
        assert_eq!(tracker.feed_at(b"{\"choices\":[{\"message\":{\"content\":\"hi\"}}]}", 1500), None);
        let summary = tracker.finish_at(1500);
        assert!(!summary.is_stream);
        assert_eq!(
            compute_decode_metrics(200, 0, 1000, Some(1000), 1500, "chat_completions", &summary),
            None
        );
    }

    #[test]
    fn failover_attempt_start_prevents_false_burst_rejection() {
        let mut tracker = StreamTimingTracker::new();
        // 第一轮尝试在 1000ms 发起并耗时 10s 失败，第二轮在 11000ms 发起，
        // 11300ms 出首字，700ms 内稳定输出 50 token → 真实等待仅 300ms，应正常测出速度。
        for step in 0..=7 {
            let _ = tracker.feed_at(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"tok\"}}]}\n\n",
                11300 + step * 100,
            );
        }
        let summary = tracker.finish_at(12100);
        assert_eq!(
            compute_decode_metrics(50, 0, 1000, Some(11000), 12100, "chat_completions", &summary),
            Some((50, 700))
        );
    }
}
