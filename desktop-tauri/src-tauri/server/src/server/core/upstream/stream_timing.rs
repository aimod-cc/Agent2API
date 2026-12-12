//! 流式响应内容首字与生成速度采样（跨协议统一口径）。
//!
//! ── 为什么单独做一个轻量采样器 ─────────────────────────────────
//! 仅靠「收到首个 HTTP 字节（TTFB）」和「总耗时」计算速度有四类系统性偏差：
//!   1. 协议空壳与心跳：Anthropic `message_start`、Responses `response.created`、
//!      Chat 空 role 帧、`: keepalive` 注释与纯换行保活都会提前锁死首响，把等待算进吐字时间；
//!   2. 非流式与假流式突发：上游缓冲突发（等 8 秒后 0.2 秒一次性吐完）会算出
//!      数千 tok/s 的传输突发，而不是模型真实解码速度；
//!   3. 隐藏/摘要思考：OpenAI Responses 加密思考或摘要、Claude `redacted_thinking`
//!      在正文前消耗大量思考 token 却未按真实节奏流式输出，计入输出会严重虚高；
//!   4. 尾部收尾延迟：部分上游（如结算/统计回传）在最后一个内容分片之后仍会等待
//!      数秒才关闭连接，用连接结束时刻作终点会把尾部等待算进生成时间。
//!
//! 本模块在透传、思考合并之前或聚合流式字节时以零修改、有界内存的方式提取内容时间线，
//! 统一服务于请求日志的「首字」与「速度」读数，并区分精确测速、参考估算与具体不可测速原因。

use serde_json::Value;

use crate::server::logging;

#[cfg(test)]
#[path = "stream_timing_tests.rs"]
mod tests;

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

/// 缓冲突发拦截常量（口径同 magpie，并兼容大上下文 + 快模型的短回复）：
/// - 中间 80% 内容流出跨度不足解码窗口的 1/8 → 严重缓冲突发，直接判不可测；
/// - 中间 80% 内容流出跨度不足解码窗口的 1/4（但 ≥ 1/8 且 ≥ 200ms）→ 温和停顿，降级为估算；
/// - 解码窗口不足 1 秒且前置等待超过窗口 4 倍，同时速率超过 1,500 tok/s → 长时间静默后瞬间吐完；
///   若速率在正常范围内则保留（窗口不足 400ms 时标记为估算），避免误杀大上下文快模型短输出；
/// - 非思考输出速率超过可见思考速率 20 倍 → 短窗口视为突发放行，长窗口降级估算。
const SEVERE_HELD_SHARE: i64 = 8;
const HELD_SHARE: i64 = 4;
const HELD_WINDOW_MS: i64 = 1_000;
const HELD_BURST_MAX_TPS: i64 = 1_500;
const SHORT_WINDOW_ESTIMATE_MS: i64 = 400;
const THINK_PACE: i64 = 20;

/// 可见思考流式节奏门槛：至少持续 200ms 才视为按真实生成节奏逐帧流出的思考。
const MIN_VISIBLE_REASONING_MS: i64 = 200;

/// 测速判定结果状态（前后端统一口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeStatus {
    Exact,
    Estimated,
    NonStream,
    TooShort,
    UpstreamBurst,
    HiddenReasoning,
    NoData,
}

impl DecodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Estimated => "estimated",
            Self::NonStream => "non_stream",
            Self::TooShort => "too_short",
            Self::UpstreamBurst => "upstream_burst",
            Self::HiddenReasoning => "hidden_reasoning",
            Self::NoData => "no_data",
        }
    }
}

/// 测速计算输出：包含有效分子分母与明确的判定状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeMetricsOutcome {
    pub status: DecodeStatus,
    pub decode_tokens: Option<i64>,
    pub decode_ms: Option<i64>,
}

impl DecodeMetricsOutcome {
    pub const fn empty(status: DecodeStatus) -> Self {
        Self {
            status,
            decode_tokens: None,
            decode_ms: None,
        }
    }

    pub const fn exact(tokens: i64, ms: i64) -> Self {
        Self {
            status: DecodeStatus::Exact,
            decode_tokens: Some(tokens),
            decode_ms: Some(ms),
        }
    }

    pub const fn estimated(tokens: i64, ms: i64) -> Self {
        Self {
            status: DecodeStatus::Estimated,
            decode_tokens: Some(tokens),
            decode_ms: Some(ms),
        }
    }
}

/// 单条流结束后的紧凑计时摘要（不含采样数组，低开销挂入遥测快照）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamTimingSummary {
    /// 确认观测到 SSE 文本流（纯 JSON 响应为 false）。
    pub is_stream: bool,
    /// 首个真实内容事件（正文 / 思考 / 工具调用）的绝对时刻（毫秒）。
    pub first_content_at: Option<i64>,
    /// 首个可见非思考输出（正文或工具调用）事件的绝对时刻（毫秒）。
    pub first_output_at: Option<i64>,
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
    /// 从 `first_output_at` 起算的中间 80% 内容流出跨度（0 表示未采样或已截断）。
    pub flow_from_output_ms: i64,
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
    output: bool,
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
    first_output_at: Option<i64>,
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
        let flow_from_output_ms = self
            .first_output_at
            .map(|from| self.flow_ms(from))
            .unwrap_or(0);
        StreamTimingSummary {
            is_stream: self.is_stream,
            first_content_at: self.first_content_at,
            first_output_at: self.first_output_at,
            first_reasoning_at: self.first_reasoning_at,
            last_reasoning_at: self.last_reasoning_at,
            last_content_at: self.last_content_at,
            reasoning_hidden: self.reasoning_hidden,
            flow_from_content_ms,
            flow_from_output_ms,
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
        if !kind.content && !kind.output {
            return None;
        }
        let mut newly_first = None;
        if self.first_content_at.is_none() {
            self.first_content_at = Some(now_ms);
            newly_first = Some(now_ms);
        }
        if kind.output && self.first_output_at.is_none() {
            self.first_output_at = Some(now_ms);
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

/// 根据流式采样摘要与用量计算测速结果与明确状态。
pub fn compute_decode_metrics(
    completion_tokens: i64,
    reasoning_tokens: i64,
    started_at: i64,
    attempt_started_at: Option<i64>,
    finished_at: i64,
    protocol: &str,
    summary: &StreamTimingSummary,
) -> DecodeMetricsOutcome {
    if !summary.is_stream {
        return DecodeMetricsOutcome::empty(DecodeStatus::NonStream);
    }
    if completion_tokens <= 0 {
        return DecodeMetricsOutcome::empty(DecodeStatus::NoData);
    }
    let Some(first_content_at) = summary.first_content_at else {
        return DecodeMetricsOutcome::empty(if summary.reasoning_hidden {
            DecodeStatus::HiddenReasoning
        } else {
            DecodeStatus::TooShort
        });
    };
    let end_at = if summary.truncated {
        finished_at
    } else {
        summary
            .last_content_at
            .unwrap_or(finished_at)
            .min(finished_at)
    };
    let reasoning = reasoning_tokens.max(0);
    // Responses 协议仅返回思考摘要或加密思考，不能按思考时长合并测速；
    // 其余协议（含 Gemini 开启 includeThoughts 时的逐片思考）只要真实持续流出，纳入整体测速。
    let visible_reasoning_protocol = protocol != "responses";
    let paced_visible_reasoning = visible_reasoning_protocol
        && !summary.reasoning_hidden
        && summary.first_reasoning_at == Some(first_content_at)
        && summary
            .first_reasoning_at
            .zip(summary.last_reasoning_at)
            .is_some_and(|(first, last)| last.saturating_sub(first) >= MIN_VISIBLE_REASONING_MS);

    let (tokens, start_at, flow_ms, excluded_reasoning) = if summary.reasoning_hidden {
        if reasoning > 0 {
            let Some(first_output_at) = summary.first_output_at else {
                return DecodeMetricsOutcome::empty(DecodeStatus::HiddenReasoning);
            };
            (
                completion_tokens.saturating_sub(reasoning),
                first_output_at,
                summary.flow_from_output_ms,
                true,
            )
        } else {
            // 存在加密/隐藏思考但上游未单报思考 token（例如 Claude redacted_thinking），
            // 输出总量混入了首字前生成的思考内容，不能用于测速。
            return DecodeMetricsOutcome::empty(DecodeStatus::HiddenReasoning);
        }
    } else if reasoning > 0 {
        if paced_visible_reasoning {
            (
                completion_tokens,
                first_content_at,
                summary.flow_from_content_ms,
                false,
            )
        } else if let Some(first_output_at) = summary.first_output_at {
            (
                completion_tokens.saturating_sub(reasoning),
                first_output_at,
                summary.flow_from_output_ms,
                true,
            )
        } else {
            return DecodeMetricsOutcome::empty(DecodeStatus::TooShort);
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
        // 剔除思考后非思考部分较短，但全过程确有持续可见思考输出（如短暂思考 + 一句简短确认）：
        // 若整体时长与输出量达标且未触发突发，回落为整体估算，避免误落为空。
        if excluded_reasoning
            && !summary.reasoning_hidden
            && summary.first_reasoning_at.is_some()
            && completion_tokens >= MIN_DECODE_TOKENS
        {
            return evaluate_window(
                completion_tokens,
                first_content_at,
                end_at,
                started_at,
                attempt_started_at,
                summary.flow_from_content_ms,
                false,
                0,
                true,
                first_content_at,
            );
        }
        return DecodeMetricsOutcome::empty(DecodeStatus::TooShort);
    }

    let outcome = evaluate_window(
        tokens,
        start_at,
        end_at,
        started_at,
        attempt_started_at,
        flow_ms,
        excluded_reasoning,
        reasoning,
        summary.truncated,
        first_content_at,
    );
    // 若剔除思考后仅剩单帧工具调用或极短正文导致不可测，但整体存在可见思考过程，回落按整体估算。
    if matches!(outcome.status, DecodeStatus::TooShort | DecodeStatus::UpstreamBurst)
        && excluded_reasoning
        && visible_reasoning_protocol
        && !summary.reasoning_hidden
        && summary.first_reasoning_at.is_some()
        && completion_tokens >= MIN_DECODE_TOKENS
    {
        return evaluate_window(
            completion_tokens,
            first_content_at,
            end_at,
            started_at,
            attempt_started_at,
            summary.flow_from_content_ms,
            false,
            0,
            true,
            first_content_at,
        );
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn evaluate_window(
    tokens: i64,
    start_at: i64,
    end_at: i64,
    started_at: i64,
    attempt_started_at: Option<i64>,
    flow_ms: i64,
    excluded_reasoning: bool,
    reasoning: i64,
    force_estimated: bool,
    first_content_at: i64,
) -> DecodeMetricsOutcome {
    let decode_ms = end_at.saturating_sub(start_at);
    let wait_origin = attempt_started_at
        .filter(|at| *at >= started_at && *at <= start_at)
        .unwrap_or(started_at);
    let wait_ms = start_at.saturating_sub(wait_origin).max(0);

    if decode_ms < MIN_DECODE_MS {
        if tokens >= 40 && wait_ms > decode_ms.saturating_mul(HELD_SHARE) {
            return DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst);
        }
        return DecodeMetricsOutcome::empty(DecodeStatus::TooShort);
    }
    if i128::from(tokens) * 1000 > i128::from(MAX_DECODE_TPS) * i128::from(decode_ms) {
        return DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst);
    }
    let long_wait_short_decode =
        decode_ms < HELD_WINDOW_MS && wait_ms > decode_ms.saturating_mul(HELD_SHARE);
    // 缓冲突发拦截 1：前置等待超过窗口 4 倍且窗口不足 1 秒，仅当速率也异常偏高（> 1,500 tok/s）时拦截，
    // 避免误杀大上下文 + 快模型的正常短回复。
    if long_wait_short_decode
        && i128::from(tokens) * 1000 > i128::from(HELD_BURST_MAX_TPS) * i128::from(decode_ms)
    {
        return DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst);
    }
    // 缓冲突发拦截 2：内容实际流出跨度严重集中（不足 1/8 窗口，或长窗口下流出跨度不足 200ms）。
    if flow_ms > 0
        && ((flow_ms < MIN_DECODE_MS && decode_ms >= HELD_WINDOW_MS)
            || flow_ms.saturating_mul(SEVERE_HELD_SHARE) < decode_ms)
    {
        return DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst);
    }

    let mut estimated =
        force_estimated || (long_wait_short_decode && decode_ms < SHORT_WINDOW_ESTIMATE_MS);
    // 温和停顿（流出跨度在 1/8 ~ 1/4 之间）：存在真实流式间隔，保留为估算速度而非丢弃。
    if flow_ms > 0 && flow_ms.saturating_mul(HELD_SHARE) < decode_ms {
        estimated = true;
    }
    // 思考后速率校验：短窗口视为突发拦截，长窗口保留为参考估算。
    if excluded_reasoning && reasoning > 0 {
        let think_ms = start_at.saturating_sub(first_content_at).max(0);
        if think_ms > 0
            && i128::from(tokens) * i128::from(think_ms)
                > i128::from(THINK_PACE) * i128::from(reasoning) * i128::from(decode_ms)
        {
            if decode_ms < HELD_WINDOW_MS {
                return DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst);
            }
            estimated = true;
        }
    }

    if estimated {
        DecodeMetricsOutcome::estimated(tokens, decode_ms)
    } else {
        DecodeMetricsOutcome::exact(tokens, decode_ms)
    }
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

fn non_empty_non_newline_json(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => {
            !text.is_empty() && !text.chars().all(|ch| ch == '\n' || ch == '\r')
        }
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(_) => true,
    }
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
                    kind.output = true;
                } else if non_empty_str(delta.get("thinking")) {
                    kind.content = true;
                    kind.reasoning = true;
                } else if non_empty_str(delta.get("partial_json")) {
                    kind.content = true;
                    kind.output = true;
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
                kind.output = true;
            }
            return kind;
        }
        // OpenAI Responses
        "response.output_text.delta" | "response.refusal.delta" => {
            if non_empty_json(value.get("delta")) {
                kind.content = true;
                kind.output = true;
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
                kind.output = true;
            }
            return kind;
        }
        "response.output_item.added" => {
            if matches!(
                value.pointer("/item/type").and_then(Value::as_str),
                Some("function_call" | "custom_tool_call")
            ) {
                kind.content = true;
                kind.output = true;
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
            if non_empty_non_newline_json(delta.get("content")) || non_empty_json(delta.get("refusal")) {
                kind.content = true;
                kind.output = true;
            }
            if non_empty_json(delta.get("tool_calls")) || non_empty_json(delta.get("function_call")) {
                kind.content = true;
                kind.output = true;
            }
        }
        return kind;
    }

    // Gemini（兼容标准 `candidates` 与 Vertex/Code Assist 外包 `response.candidates`）
    if let Some(candidates) = value
        .get("candidates")
        .or_else(|| value.pointer("/response/candidates"))
        .and_then(Value::as_array)
    {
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
                        kind.output = true;
                    }
                } else if non_empty_json(part.get("functionCall")) {
                    kind.content = true;
                    kind.output = true;
                }
            }
        }
    }

    kind
}
