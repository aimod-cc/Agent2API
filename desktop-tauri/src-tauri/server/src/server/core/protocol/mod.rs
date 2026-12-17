//! 跨协议转换使用 Chat Completions 作为中间形态。
//! 同协议请求另存原生体并绕过转换，签名、扩展字段与原生事件不经过 Chat 重建。
//! 内置与插件适配器仍消费 Chat；自定义上游在发送时按实际协议选择原生或转换路径。
//!
//! ── 文件分工 ────────────────────────────────────────────────
//!   mod.rs               本文件：共享原语（取值/转义/随机 id/SSE 编解码/行缓冲）
//!   responses.rs         Responses ↔ Chat（下游 Responses 入口的回程翻译）
//!   anthropic.rs         Anthropic Messages ↔ Chat（同上）
//!   responses_outbound.rs chat → Responses 上游的出站翻译（自定义提供商转发）
//!   anthropic_outbound.rs chat → Anthropic 上游的出站翻译（同上）
//!   ai_sdk_ndjson.rs      上游 **AI SDK v5 风格 NDJSON** → chat SSE
//!                         （公开流格式；插件报 `UpstreamKind::Ndjson` 时用它，
//!                         网关只认事件词表，见该文件模块头）
//!   antigravity_stream.rs 上游 Gemini v1internal SSE → chat SSE
//!                         （Antigravity 的实现已搬到插件，这里只留**响应**
//!                         翻译：请求信封与 schema 清洗随插件走了）
//!   history.rs           内部 Chat 体的历史 sanitize（客户端带来的畸形工具历史）
//!
//! 出站几个文件与回程两个文件方向相反：回程服务「下游说 X」的入口
//! （`api::protocol`），出站服务「上游说 X」的转发（自定义家
//! `providers::custom::forward` 与插件家申报的异形上游通道）。单开文件而不是塞回原文件：两个
//! 回程文件早已超过项目约定的单文件行数（各自 1000+ 行），出站方向
//! 又是完整独立的一套（请求转换 + SSE 状态机），分开后各自内聚。
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：本模块零 unwrap/expect/panic，取值一律走 Option 链；
//! 不做网络、不碰文件、不认识 axum（纯函数 + 状态机，便于单独推演）。

pub mod anthropic;
pub mod anthropic_outbound;
pub mod anthropic_thinking;
pub mod antigravity_signature_cache;
pub mod antigravity_stream;
pub mod chatglm_stream;
pub mod decisions;
mod decisions_response;
pub mod ai_sdk_ndjson;
pub mod freeform;
pub mod gemini;
pub mod history;
pub mod native;
pub mod native_tool;
pub mod responses;
pub mod responses_outbound;
mod responses_phase;
pub mod tool_plan;
pub mod tool_schema;
pub mod usage;

use std::borrow::Cow;

use serde_json::Value;

/// JS 的 `String(value)`：非字符串也照转（`null` → 空串，与 `value == null ? ""` 同）。
///
/// 转换层到处要按「客户端给的可能是任何 JSON 类型」处理（手写的请求体里
/// `model` 可能是数字、`name` 可能是对象），而 JS 参考实现处处是 `stringValue`。
/// 统一走这一个函数，避免各处 `as_str().unwrap_or("")` 把数字静默丢掉。
pub fn string_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 取一个对象成员并转成字符串（缺失 → 空串）
pub fn string_field(value: &Value, key: &str) -> String {
    value.get(key).map(string_value).unwrap_or_default()
}

/// 工具结果只有图片、没有文本时，在 Chat 的 `tool` 消息里留的占位正文。
///
/// 不能让 content 空着：tool 消息的 content 是必填，空串在部分上游会被拒；
/// 这句话同时告诉模型「图在紧接着的那条消息里」—— 否则它只看得到工具返回了空。
///
/// 两处入站翻译共用同一句（Responses 的 `function_call_output`、Anthropic 的
/// `tool_result`）：它们把图片挪出 tool 消息的理由与落点完全一样，文案也就不该
/// 分家 —— 排查时在同一处看到这句话，就知道是同一类处理。
pub const TOOL_IMAGE_PLACEHOLDER: &str =
    "(the tool returned an image; it is attached in the following message)";

/// JS 的 `jsonText(value)`：字符串原样返回，其余 JSON 序列化。
///
/// 用途是「把任意 JSON 塞进一个字符串字段」（工具参数、工具输出）。
/// 序列化失败只可能是内部数据坏了（`Value` 本身一定能序列化，除非有环），
/// 这里给空串而不是 panic。
pub fn json_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// JS 真值判定（`Boolean(x)`）——参考实现里满地的 `if (x)` 都是这个语义
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|item| item != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
/// 生成一个带前缀的随机 id（`msg_<32位十六进制>` 形态）。
///
/// ── 为什么不用时间戳或自增 ────────────────────────────────────
/// 这些 id 会出现在**下发帧**里（`response.id` / `message.id` / `tool_use.id`），
/// 客户端可能用它做关联与去重。同一秒内的两次请求若拿到相同 id，
/// 客户端侧的关联就会串台 —— 时间戳做不到唯一，自增又要引入全局状态。
/// 随机源走 `getrandom`（本项目已是直接依赖，Qoder 的 PKCE 用它）。
///
/// 随机源失败（几乎不可能）时退回时间戳：id 的**唯一性**在那种情况下降级，
/// 但比返回空串好 —— 空 id 会让客户端直接解析失败。
pub fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        return format!("{prefix}_{:x}", crate::server::logging::now_ms());
    }
    let mut out = String::with_capacity(prefix.len() + 1 + 32);
    out.push_str(prefix);
    out.push('_');
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 从内容块数组里抽出纯文本（只认 text 类块）。
///
/// 对应参考实现的 `contentText`：字符串直接返回；数组则把
/// `text` / `input_text` / `output_text` 三类块的 `text` 拼接。
/// 其它类型（图片、工具结果）**不参与拼接** —— 它们是结构化内容，
/// 拍平成文本会丢失语义，需要它们的调用点各自处理。
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.as_str() {
                    out.push_str(text);
                    continue;
                }
                let kind = part.get("type").map(string_value).unwrap_or_default();
                let kind = kind.to_lowercase();
                if matches!(kind.as_str(), "text" | "input_text" | "output_text") {
                    out.push_str(&string_field(part, "text"));
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// 内容块数组（非数组时给空切片语义）——大量调用点要遍历它
pub fn content_parts(content: &Value) -> &[Value] {
    match content.as_array() {
        Some(parts) => parts.as_slice(),
        None => &[],
    }
}
/// 组装一条带 `event:` 行的 SSE 帧（Responses 与 Anthropic 都要求事件名）。
///
/// Anthropic 官方 SSE **只发 `event:` 行 + `data:` 行**（`data` 里也带 `type`），
/// Responses 同形。两家的客户端解析器都按 `event:` 分派，所以事件名必须发。
pub fn event_frame(event: &str, value: &Value) -> bytes::Bytes {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    bytes::Bytes::from(format!("event: {event}\ndata: {text}\n\n"))
}

/// 组装一条 **chat** SSE 帧（`data: <JSON>\n\n`，不带 `event:` 行 ——
/// Chat 协议的 SSE 只有 data 行）。
///
/// 与 `upstream::sse::sse_frame` 同形；转换模块刻意不依赖 upstream 模块树
/// （`core::protocol` 的定位是纯函数 + 状态机），这里留一份同口径实现。
/// 出站转换器（`*_outbound`）折出的 chat 帧全部走这里，帧形状才能保证
/// 是下游既有消费层（`ForwardStream` / 聚合器 / 出口翻译器）认得的样子。
pub fn chat_frame(value: &Value) -> bytes::Bytes {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    bytes::Bytes::from(format!("data: {text}\n\n"))
}

/// 按候选键顺序从对象里读一个整数（都取不到给 0）。
///
/// usage 字段在各家协议里命名不一（Chat 是 `prompt_tokens`、Responses 是
/// `input_tokens`），两个出站转换器折 usage 时统一走这里，避免各写各的
/// 取值链。先试整数、再放宽到有限小数（部分上游把 token 数发成浮点）。
pub fn json_number_of(value: &Value, keys: &[&str]) -> i64 {
    for key in keys {
        let Some(field) = value.get(*key) else {
            continue;
        };
        if let Some(number) = field.as_i64() {
            return number;
        }
        if let Some(number) = field.as_f64().filter(|number| number.is_finite()) {
            return number as i64;
        }
    }
    0
}

/// 单行字节上限：跨 chunk 滞留的半行累计到这个长度还没见到换行，就判定上游异常。
///
/// 三处行缓冲（本文件的 [`SseLineBuffer`]、`ai_sdk_ndjson` 的 NDJSON 行缓冲、
/// `upstream::sse` 的 reasoning 合并器）与非流式聚合器共用这一份：同一条上游流
/// 不该因为「客户端要不要流式」而在不同的字节数上被拦下或放过。
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// 单行超过 [`MAX_LINE_BYTES`] 时的错误文案（流式路径的错误帧与非流式聚合器的 502 共用）。
pub const LINE_TOO_LONG_MESSAGE: &str = "上游返回的单行数据过大，已中断";

/// 把一段文本按 SSE 规范拆成一个个 `data:` 载荷。
///
/// ── 为什么需要它（不能直接按 `\n` 切）────────────────────────
/// 上游字节流是**按 TCP 分片**到达的，一帧 JSON 完全可能被切成两半
/// （分片点落在一行中间）。所以必须有一个跨 chunk 的行缓冲：
/// 只处理到最后一个 `\n` 为止，剩下的半行留到下一段。
/// 这与 `core::upstream::sse` 的 ReasoningCoalescer 是同一套缓冲语义，
/// 但那个状态机还兼职「reasoning 合并 + 透传」，这里只需要**解析**。
///
/// 缓冲按**字节**而不是 String：思考内容里中文占大头，而分片完全可能把一个
/// 3 字节的汉字切成两半，按 String 缓冲会把那一半解码成 U+FFFD（内容损坏）。
pub struct SseLineBuffer {
    tail: Vec<u8>,
    /// 单行上限（字节）：默认 [`MAX_LINE_BYTES`]，自带更大预算的路径用 [`Self::with_limit`] 自定
    max_line_bytes: usize,
    /// 滞留的半行已超过单行上限（见 [`Self::overflowed`]）
    overflowed: bool,
}

// 不用 derive：派生出来的 `Default` 会把单行上限置成 0，必须走 `new()` 的默认值
impl Default for SseLineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl SseLineBuffer {
    pub fn new() -> Self {
        Self { tail: Vec::new(), max_line_bytes: MAX_LINE_BYTES, overflowed: false }
    }

    /// 带调用方自定的单行上限（字节）；不给时是 [`MAX_LINE_BYTES`]。
    ///
    /// 给自带更大预算的路径用。例如生图的 Gemini SSE 一帧就是一张图的 base64，
    /// 那条路径的总预算是 96 MiB，单行上限跟着它走，而不是对话默认的 8 MiB。
    pub fn with_limit(max_line_bytes: usize) -> Self {
        Self { max_line_bytes, ..Self::new() }
    }

    /// 吃一段字节，吐出其中**完整**的 `data:` 载荷（0..n 个）。
    ///
    /// 返回值里 `None` 表示 `[DONE]`（调用方据此收尾）。非 `data:` 行
    /// （`event:` / 注释 / 空行）在这里被跳过：本模块的调用方只关心载荷，
    /// 事件名从 JSON 的 `type` 字段读（两家的 SSE 都在 data 里带了 type，
    /// 这也是参考实现 `event.type || frame.event` 的取值顺序）。
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        // 已超限的流不再缓冲任何字节（见下面超限处的说明）
        if self.overflowed {
            return out;
        }
        self.tail.extend_from_slice(chunk);
        let mut start = 0usize;
        while let Some(offset) = self.tail[start..].iter().position(|byte| *byte == b'\n') {
            let end = start + offset;
            let line = String::from_utf8_lossy(&self.tail[start..end]).to_string();
            Self::take_line(&line, &mut out);
            start = end + 1;
        }
        self.tail.drain(..start);
        // 滞留的半行超过上限：上游一直不发换行，再收下去内存就没有上界。丢弃这一截并
        // 判定这条流失败 —— 既不整行交出、也不截断后继续解析（残缺的 JSON 会被下游
        // 静默丢弃，那等于把一次协议故障洗成一次内容变少的「成功」）。判据放在消费
        // 完整行**之后**：一个分片里可以有很多条完整的短行，只有剩下没见到换行的
        // 那一截才占着内存。与非流式聚合器同一口径。
        if self.tail.len() > self.max_line_bytes {
            self.tail = Vec::new();
            self.overflowed = true;
        }
        out
    }

    /// 流结束：把残留的半行也当一帧处理。
    ///
    /// ── 为什么这里**要**冲刷（与 ReasoningCoalescer 相反）────────
    /// 那个状态机冲刷 tail 会向下游透传一条可能残缺的帧，风险大于收益，
    /// 所以它刻意不冲刷。这里不同：我们是**翻译器**，残缺的 JSON 会被
    /// `serde_json` 拒绝并静默丢弃（不会构造出非法帧），而「上游发完最后一帧
    /// 却没带收尾换行」这种情况（`a` 类）能因此被正确识别 —— 少了这一步，
    /// 流的最后一个内容分片会凭空消失。
    pub fn finish(&mut self) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        // 超限的流：半行已在超限时丢弃，这里不能再把它当成一帧
        if self.overflowed || self.tail.is_empty() {
            return out;
        }
        let line = String::from_utf8_lossy(&self.tail).to_string();
        self.tail.clear();
        Self::take_line(&line, &mut out);
        out
    }

    /// 滞留的半行是否已超过单行上限（默认 [`MAX_LINE_BYTES`]，或调用方经
    /// [`Self::with_limit`] 给的值）。
    ///
    /// 置位后 [`Self::push`] 与 [`Self::finish`] 都不再产出任何载荷。调用方据此把这条流
    /// 折成错误（chat 错误帧 + `[DONE]`）并结束它，不要按「流正常结束」收尾 —— 那会把
    /// 一次已知的截断报成成功的补全。
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// 处理一行：只取 `data:` 行，跳过事件名/注释/空行
    fn take_line(line: &str, out: &mut Vec<Option<String>>) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(rest) = line.strip_prefix("data:") else {
            return; // event: / id: / 注释 / 空行都不带载荷
        };
        let data = rest.trim();
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            out.push(None);
            return;
        }
        out.push(Some(data.to_string()));
    }
}

// ─── 内部暂存字段（跨协议保真）────────────────────────────────
//
// ── 解决什么问题 ────────────────────────────────────────────
// Chat 是本网关的内部枢纽形态，但它**表达能力比两端都窄**：下游 Anthropic 的
// `cache_control`（提示缓存断点）、`tool_result.is_error`（工具失败标记）与
// 下游 Responses 的 reasoning `encrypted_content`（store=false 的推理连续性
// 载体）在 Chat 里都没有对应字段，翻译时直接丢弃会丢失语义。参考实现
// 9Router 在这三处的取舍都是「保真」（保留 cache_control、恢复 is_error、
// 暂存并在 Responses 出站恢复 encrypted_content），本模块跟进同一取舍。
//
// ── 机制 ────────────────────────────────────────────────────
// 入口翻译时把这些字段挂在**内部 Chat 形态**上（`_wb_` 前缀，见下面各常量），
// 交给出站侧时只有两种归宿：
//   · **翻译出站**（`anthropic_outbound` / `responses_outbound`）：消费字段、
//     恢复到上游协议的对应位置 —— 出站体是重新构造的，内部字段自然不外泄；
//   · **透传出站**（内置家适配器、自定义家 chat 透传）：发送前调用
//     [`strip_internal_fields`] 统一剥离。
//
// 剥离为什么是**必须**的而不是洁癖：严格校验的 OpenAI 兼容上游会拒绝 assistant
// 消息上的未知字段并整轮 400（9Router 在 Groq / Mistral 上真实踩过
// `reasoning_content` 这一坑，见它的 stripContinuityFields 注释）。内部字段
// 的形状更陌生，必须一律不给上游见到。
//
// 挂载粒度的取舍：cache_control 在 Anthropic 里是**块级**的，但内部 Chat 的
// 消息 content 可能被折叠成字符串（`collapse_content`），块级位置无从谈起；
// 这里降级为**消息级**（取该消息最后一个带 cache_control 的块的值），出站时
// 落回该消息最后一个可挂载的块上。Claude Code 的断点本来就打在消息末尾块上，
// 这个粒度足以命中缓存；块级精度损失换取整条链路的简单，是划算的。

/// cache_control 的暂存字段（消息对象 / 工具对象上，值 = 原样的 cache_control 对象）
pub const FIELD_CACHE_CONTROL: &str = "_wb_cache_control";
/// tool_result 的 is_error 暂存字段（role:"tool" 消息上，仅在 true 时写入）
pub const FIELD_IS_ERROR: &str = "_wb_is_error";
/// reasoning encrypted_content 的暂存字段（assistant 消息上，值 = 原样的加密串）
pub const FIELD_ENCRYPTED_CONTENT: &str = "_wb_encrypted_content";

/// 内部暂存字段的前缀：剥离按**前缀**而不是逐个常量 —— 将来加新字段时
/// 剥离层自动覆盖，不会因为忘了同步清单而把内部字段漏给上游。
const INTERNAL_FIELD_PREFIX: &str = "_wb_";

/// 剥离请求体上的全部内部暂存字段（`_wb_` 前缀：顶层、每条消息、每个工具）。
///
/// 没有任何内部字段时返回 `Cow::Borrowed` 原体（零拷贝 —— 这是绝大多数请求
/// 的形态：chat 入口根本不产生暂存字段）；有字段才克隆副本。
pub fn strip_internal_fields(body: &Value) -> Cow<'_, Value> {
    let Some(object) = body.as_object() else {
        return Cow::Borrowed(body);
    };
    let top_dirty = object.keys().any(|key| key.starts_with(INTERNAL_FIELD_PREFIX));
    let messages_dirty = object
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| messages.iter().any(has_internal_fields));
    let tools_dirty = object
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| tools.iter().any(has_internal_fields));
    if !top_dirty && !messages_dirty && !tools_dirty {
        return Cow::Borrowed(body);
    }
    let mut next = object.clone();
    next.retain(|key, _| !key.starts_with(INTERNAL_FIELD_PREFIX));
    if let Some(messages) = next.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages.iter_mut() {
            strip_on_object(message);
        }
    }
    if let Some(tools) = next.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            strip_on_object(tool);
        }
    }
    Cow::Owned(Value::Object(next))
}

/// 一个对象上是否带内部暂存字段
fn has_internal_fields(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().any(|key| key.starts_with(INTERNAL_FIELD_PREFIX)))
}

/// 原地剥掉一个对象上的内部暂存字段（对象本身存在才调用）
fn strip_on_object(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| !key.starts_with(INTERNAL_FIELD_PREFIX));
    }
}

/// 文本是否非空且仅由换行符（LF/CR）组成（用于识别思考期穿插的保活换行分片）。
pub(super) fn is_newline_only(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|ch| ch == '\n' || ch == '\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 单行上限的边界：跨 chunk 滞留的半行**恰好**等于上限时不算超限 ——
    /// 分两片送、全程不带换行，补上换行后整行照常交出。上限只拦「超了」，
    /// 不能把贴着上限的合法流一并拦掉。
    #[test]
    fn sse_line_buffer_delivers_a_half_line_at_exactly_the_line_buffer_limit() {
        let mut buffer = SseLineBuffer::new();
        // `data: ` + 载荷，总长恰好是上限
        let mut line = b"data: ".to_vec();
        line.resize(MAX_LINE_BYTES, b'a');
        assert!(buffer.push(&line[..MAX_LINE_BYTES / 2]).is_empty());
        assert!(buffer.push(&line[MAX_LINE_BYTES / 2..]).is_empty(), "不带换行的半行不产出载荷");
        let payloads = buffer.push(b"\n");
        assert_eq!(payloads.len(), 1, "半行恰好等于上限：补上换行后整行照常交出");
        assert_eq!(payloads[0].as_deref().map(str::len), Some(MAX_LINE_BYTES - "data: ".len()));
    }

    /// 半行超过上限：这条流已被判定为失败，超限的那一行**不再交出** —— 既不整行、
    /// 也不截断后继续解析。上游后来补上的换行与 `[DONE]` 一并作废，什么都不产出。
    #[test]
    fn sse_line_buffer_drops_an_oversized_half_line_at_the_line_buffer_limit() {
        let mut buffer = SseLineBuffer::new();
        let mut oversized = b"data: ".to_vec();
        oversized.resize(MAX_LINE_BYTES + 1, b'a');
        assert!(buffer.push(&oversized).is_empty());
        assert!(
            buffer.push(b"\n\ndata: [DONE]\n\n").is_empty(),
            "超限的行即使后来等到换行也不能交出"
        );
        assert!(buffer.finish().is_empty(), "被截断的半行不能在流结束时被当成一帧");
    }

    /// 上限只管「没见到换行的那一截」：一个分片里有很多条完整的短行时，哪怕总长超过
    /// 上限也照常全部交出 —— 所以判定必须在消费完整行之后做，不能拿「已缓冲 + 本片」
    /// 的总长预判。
    #[test]
    fn sse_line_buffer_delivers_complete_lines_even_when_one_chunk_exceeds_the_line_buffer_limit() {
        let mut buffer = SseLineBuffer::new();
        // 三条各 4 MiB 的完整行放在同一个分片里：总长 12 MiB，超过上限
        let mut line = b"data: ".to_vec();
        line.resize(MAX_LINE_BYTES / 2, b'a');
        line.push(b'\n');
        let payloads = buffer.push(&line.repeat(3));
        assert_eq!(payloads.len(), 3, "完整的行不受单行上限影响，三条都要交出");
        assert!(payloads.iter().all(Option::is_some), "交出的都是载荷，不是 [DONE]");
    }

    /// 自带更大预算的路径可以自定单行上限：这里给 32 字节——半行恰好 32 字节不算超限，
    /// 33 字节才丢弃。其余调用方不给上限，仍是默认的 [`MAX_LINE_BYTES`]。
    #[test]
    fn sse_line_buffer_applies_a_caller_supplied_line_buffer_limit() {
        let mut line = b"data: ".to_vec();
        line.resize(32, b'a');
        let mut buffer = SseLineBuffer::with_limit(32);
        assert!(buffer.push(&line).is_empty());
        let payloads = buffer.push(b"\n");
        assert_eq!(payloads.len(), 1, "半行恰好等于自定上限：不算超限");

        line.push(b'a');
        let mut buffer = SseLineBuffer::with_limit(32);
        assert!(buffer.push(&line).is_empty());
        assert!(
            buffer.push(b"\n").is_empty(),
            "半行超过自定上限：之后的字节不再交出"
        );
    }
}
