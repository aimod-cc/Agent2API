//! Responses API（`POST /v1/responses`）↔ Chat Completions 的双向转换。
//!
//! ── 方向约定 ────────────────────────────────────────────────
//! 本模块所有函数名都是 `X_from_chat` / `chat_from_X` 的读法：
//!   - `*_from_chat`：把**下游**的 Responses 请求/响应翻译成 Chat
//!   - `chat_from_*`：把**上游**的 Chat 响应翻译回 Responses
//! 命名刻意与参考实现（`responsesRequestToChat` 之类）不同：那种「A to B」
//! 在双向代码里很容易看反方向，而方向搞反是这类模块最贵的 bug。
//!
//! ── 支持范围（有意收窄的部分，都在这里交代清楚）──────────────
//! Responses 有一批**有状态**字段（`previous_response_id` / `conversation` /
//! `prompt` / `background`）—— 它们依赖服务端保存历史，而本网关是无状态的
//! 转发层（上游是各家第三方服务，没有哪家实现 Responses 的服务端状态）。
//! 这些字段**直接报 400** 而不是静默忽略：静默忽略会让客户端以为多轮上下文
//! 被记住了，实际每一轮都在裸问，症状（模型「失忆」）很难归因到网关。
//! 参考实现同样把这条列为「无法转换」。
//!
//! `store` 字段我们固定下发 `false`：上游不存，告诉客户端「存了」是撒谎。
//!
//! ── 思考内容怎么表达 ────────────────────────────────────────
//! Chat 侧是 `reasoning_content`（字符串），Responses 侧是 `output` 数组里的
//! `{type:"reasoning", summary:[{type:"summary_text", text}]}` 项。
//! 回程（Responses → Chat）时把 reasoning 项折回 `reasoning_content`。

use serde_json::{json, Map, Value};

use super::{
    content_parts, content_text, event_frame, freeform, is_newline_only, is_truthy, json_text,
    native_tool, random_id, responses_phase, string_field, string_value, tool_plan,
    SseLineBuffer, TOOL_IMAGE_PLACEHOLDER, FIELD_ENCRYPTED_CONTENT,
};
use crate::server::logging;

/// 无法跨协议转换时的错误文案（`Err` 的载荷）。
///
/// 为什么是「文案」而不是错误类型：调用点（`api::protocol`）把它原样包成
/// 400 响应，转换层不需要知道 HTTP 状态码 —— 保持纯函数才好单独推演。
pub type ConvertError = String;

/// 有状态字段：本网关无状态，这些字段一律拒绝（理由见模块头）
const STATEFUL_FIELDS: [&str; 4] =
    ["previous_response_id", "conversation", "prompt", "background"];

// ─── 请求：Responses → Chat ─────────────────────────────────

/// Responses 请求体 → Chat Completions 请求体。
///
/// `model` 由调用方保证已填充（模型路由在 handler 里统一做，见 `api::chat`），
/// 这里只做协议翻译。
pub fn chat_from_responses(body: &Value) -> Result<Value, ConvertError> {
    for field in STATEFUL_FIELDS {
        if body.get(field).map(is_truthy).unwrap_or(false) {
            return Err(format!(
                "字段 {field} 需要服务端保存对话状态，本网关是无状态转发，无法支持"
            ));
        }
    }
    let mut out = Map::new();
    out.insert("model".to_string(), body.get("model").cloned().unwrap_or(Value::Null));

    let plan = tool_plan::plan_tools(body);
    let messages = messages_from_input(body.get("instructions"), body.get("input"), &plan)?;
    out.insert("messages".to_string(), Value::Array(messages));
    out.insert(
        "stream".to_string(),
        Value::Bool(body.get("stream").and_then(Value::as_bool).unwrap_or(false)),
    );

    // max_output_tokens → max_completion_tokens（Responses 的字段名）
    if let Some(value) = body.get("max_output_tokens").filter(|value| is_truthy(value)) {
        out.insert("max_completion_tokens".to_string(), value.clone());
    }
    for key in [
        "temperature",
        "top_p",
        "service_tier",
        "parallel_tool_calls",
        "user",
        "metadata",
        "prompt_cache_key",
    ] {
        if let Some(value) = body.get(key) {
            if !value.is_null() {
                out.insert(key.to_string(), value.clone());
            }
        }
    }
    // 工具声明：收集 + 摊平（namespace 展开、custom 记名）。两个来源都要收 ——
    // 顶层 `tools`，以及 `input[]` 里 `type:"additional_tools"` 的项（Codex 的
    // Responses Lite 路径把工具塞在 input 里、顶层 `tools` 为 null）。详见
    // `tool_plan` 模块头：只认顶层字段是 2026-09「Codex 调不动工具」的根因。
    if !plan.declarations.is_empty() {
        let mut converted: Vec<Value> = Vec::new();
        let mut downgraded: Vec<String> = Vec::new();
        let mut natives: Vec<Value> = Vec::new();
        for tool in &plan.declarations {
            if let Some(function) = tool_to_chat(tool) {
                converted.push(function);
                continue;
            }
            // 没转出来的分两类。custom（freeform）是**要**降级的 —— 漏了就是
            // 静默失效（Codex 的 exec / apply_patch 全部失效即由此而来）；
            // 其余（web_search / tool_search / file_search 等 Responses 宿主工具）
            // 是**上游服务端执行**的原生能力：保真携带（原样 + 来源标记），
            // 去留交给出站侧按目标协议定（见 `native_tool` 模块头）。
            // 曾经在这里直接丢弃 —— issue #61 / #55 的「原生搜索不可用」即由此来。
            if freeform::is_custom_tool(tool) {
                if let Some(function) = freeform::downgrade_custom_tool(tool) {
                    downgraded.push(string_field(tool, "name"));
                    converted.push(function);
                    continue;
                }
            }
            natives.push(native_tool::carry(tool, native_tool::ORIGIN_RESPONSES));
        }
        if !natives.is_empty() {
            logging::verbose(
                "[Responses]",
                &format!(
                    "原生（服务端执行）工具声明 {} 条随行：{}",
                    natives.len(),
                    natives
                        .iter()
                        .map(tool_plan::tool_kind_label)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
            converted.extend(natives);
        }
        if !downgraded.is_empty() {
            logging::verbose(
                "[Responses]",
                &format!(
                    "自由文本（custom）工具已降级为 function：{}",
                    downgraded.join(", ")
                ),
            );
        }
        if !converted.is_empty() {
            logging::verbose(
                "[Responses]",
                &format!(
                    "工具声明 {} 条（含命名空间展开）→ 已转发 {} 条",
                    plan.declarations.len(),
                    converted.len()
                ),
            );
            out.insert("tools".to_string(), Value::Array(converted));
        }
    }
    if let Some(choice) = body.get("tool_choice").filter(|value| is_truthy(value)) {
        out.insert("tool_choice".to_string(), tool_choice_to_chat(choice, &plan)?);
    }
    // text.format → response_format
    if let Some(format) = body.pointer("/text/format").filter(|value| is_truthy(value)) {
        out.insert("response_format".to_string(), format_to_chat(format));
    }
    // reasoning.effort → reasoning_effort（本项目的上游都认这个 Chat 扩展字段）
    if let Some(effort) = body.pointer("/reasoning/effort").filter(|value| has_effort(value)) {
        let normalized = match effort {
            Value::String(text) => Value::String(text.trim().to_ascii_lowercase()),
            other => other.clone(),
        };
        out.insert("reasoning_effort".to_string(), normalized);
    }
    Ok(Value::Object(out))
}

fn has_effort(value: &Value) -> bool {
    !string_value(value).trim().is_empty()
}

/// `instructions` + `input` → Chat 的 `messages` 数组。
///
/// `input` 有四种形态，都要处理：
///   - 字符串（单轮用户输入）
///   - 消息项数组（`{type:"message", role, content}` 或裸 `{role, content}`）
///   - 内容块数组（`input_text` / `input_image` / …，视为一条 user 消息）
///   - 上述的混合
fn messages_from_input(
    instructions: Option<&Value>,
    input: Option<&Value>,
    plan: &tool_plan::ToolPlan,
) -> Result<Vec<Value>, ConvertError> {
    let mut messages: Vec<Value> = Vec::new();
    if let Some(text) = instructions.and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
        messages.push(json!({ "role": "system", "content": text }));
    }
    let Some(input) = input else {
        return Ok(messages);
    };
    if let Some(text) = input.as_str() {
        messages.push(json!({ "role": "user", "content": text }));
        return Ok(messages);
    }
    let Some(items) = input.as_array() else {
        // 单个对象（非数组）也接受：客户端偶尔直接给一个 message 项
        if input.is_object() {
            let mut pending = PendingReasoning::default();
            let mut images = PendingImages::default();
            push_input_item(&mut messages, input, &mut pending, &mut images, plan)?;
            images.flush(&mut messages);
            merge_successive_assistants(&mut messages);
        }
        return Ok(messages);
    };
    // 跨项状态：reasoning 项的正文要挂到**它旁边那条** assistant 消息上，
    // 而两者在 `input[]` 里是平级的两个项（见 `PendingReasoning` 的说明）；
    // 工具结果带回来的图片同样要跨项攒（见 `PendingImages`）
    let mut pending = PendingReasoning::default();
    let mut images = PendingImages::default();
    for item in items {
        if let Some(text) = item.as_str() {
            // 裸字符串是客户端在说话：本轮的图片要先落地，才不会与工具结果脱节
            images.flush(&mut messages);
            messages.push(json!({ "role": "user", "content": text }));
            continue;
        }
        push_input_item(&mut messages, item, &mut pending, &mut images, plan)?;
    }
    // 收尾：最后一批工具结果后面没有「下一项」来触发下线，这里补一次
    // （客户端把请求停在工具结果上、等模型继续，正是最常见的形状）
    images.flush(&mut messages);
    merge_successive_assistants(&mut messages);
    Ok(messages)
}

/// 把**连续的多条 assistant 消息合并成一条**。
///
/// ── 为什么必须合并（这是 400 的真正原因）────────────────────
/// DeepSeek 明确拒绝连续的 assistant 消息，报错原文：
/// `does not support successive user or assistant messages … You should
/// interleave the user/assistant messages in the message sequence.`
///
/// 而 Codex 走 Responses 时**每一轮都可能产生连续的 assistant 项**：它把
/// 「先说一句话」和「发起工具调用」拆成两个平级项
/// （`reasoning → message → custom_tool_call`），转换后就是两条紧挨着的
/// assistant 消息。真实数据：43 条抓包请求里，唯一出现连续 assistant 的那条
/// 就是唯一一次 400；同一批里连续 **user** 消息有 1~7 对却全部成功 ——
/// 可见被拒的确实是「连续 assistant」这个形状，与 reasoning 无关。
///
/// ── 合并规则 ────────────────────────────────────────────────
/// 后一条并入前一条，字段按语义合并：
///   - `content`：两段文本**换行拼接**（前一条是引言、后一条是动作说明，
///     都是模型的话，拼起来语义不变）；
///   - `tool_calls`：**数组相加**（并行/连续调用，上游按数组逐条执行）；
///   - `reasoning_content`：保留先到的（同一轮的思考本来就该一致，
///     真有出入时以先到的为准，与 [`PendingReasoning`] 同一口径）。
///
/// 合并结果正是 DeepSeek 接受的形状 —— 也是 Codex 自己发出来的合法形状
/// （`content` 与 `tool_calls` 同在一条 assistant 上）。
fn merge_successive_assistants(messages: &mut Vec<Value>) {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages.drain(..) {
        let can_merge = message.get("role").and_then(Value::as_str) == Some("assistant")
            && out
                .last()
                .and_then(|last| last.get("role"))
                .and_then(Value::as_str)
                == Some("assistant");
        if !can_merge {
            out.push(message);
            continue;
        }
        let Some(previous) = out.last_mut().and_then(Value::as_object_mut) else {
            out.push(message);
            continue;
        };
        let Some(incoming) = message.as_object() else {
            continue;
        };
        merge_assistant_fields(previous, incoming);
    }
    *messages = out;
}

/// 把 `incoming` 的字段并进 `previous`（见 [`merge_successive_assistants`]）
fn merge_assistant_fields(previous: &mut Map<String, Value>, incoming: &Map<String, Value>) {
    // content：两段文本换行拼接。空串/Null 视为「没有这段」
    let merged_text = {
        let a = text_of(previous.get("content"));
        let b = text_of(incoming.get("content"));
        match (a.is_empty(), b.is_empty()) {
            (true, true) => None,
            (false, true) => Some(a),
            (true, false) => Some(b),
            (false, false) => Some(format!("{a}\n{b}")),
        }
    };
    match merged_text {
        Some(text) => {
            previous.insert("content".to_string(), Value::String(text));
        }
        None => {
            // 两条都没有正文：保持 Null（带 tool_calls 的 assistant 常是这种）
            if !previous.contains_key("content") {
                previous.insert("content".to_string(), Value::Null);
            }
        }
    }
    // tool_calls：数组相加
    let incoming_calls = incoming.get("tool_calls").and_then(Value::as_array);
    if let Some(calls) = incoming_calls.filter(|calls| !calls.is_empty()) {
        match previous.get_mut("tool_calls").and_then(Value::as_array_mut) {
            Some(existing) => existing.extend(calls.iter().cloned()),
            None => {
                previous.insert("tool_calls".to_string(), Value::Array(calls.clone()));
            }
        }
    }
    // reasoning_content：保留先到的（`entry` 语义：已有就不覆盖）
    if let Some(reasoning) = incoming.get("reasoning_content").cloned() {
        previous
            .entry("reasoning_content".to_string())
            .or_insert(reasoning);
    }
}

/// 取消息 `content` 的纯文本形态（字符串直接用；其余交给 `content_text`）
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(other) => content_text(other),
        None => String::new(),
    }
}

/// 等待归位的 reasoning 正文（跨 input 项的暂存）。
///
/// ── 为什么需要跨项状态 ──────────────────────────────────────
/// Responses 的 reasoning 是**独立于** function_call 的兄弟项，两者平级：
///
/// ```text
/// input: [ … , {type:"reasoning", summary:[…]}, {type:"function_call", …} , … ]
/// ```
///
/// 而 Chat 侧没有「独立的思考项」这个概念 —— 思考只能作为 `reasoning_content`
/// 挂在某条 assistant 消息上。于是转换必须把这两项**合并**成一条消息。
///
/// ── 为什么必须合并（不合并就是 400）────────────────────────
/// DeepSeek 等 thinking 模型要求：请求带 `tools` 时，历史里每个
/// assistant 轮次的 `reasoning_content` 都要完整回传，漏掉就返回
/// `400 the reasoning content from the previous turn must be passed back in
/// thinking mode`。原实现把 reasoning 项整个丢掉，于是每一条带工具调用的
/// 历史都缺 reasoning —— Codex 走 Responses 时必然踩中（它每轮都带工具）。
///
/// ── 同一轮的**每条** assistant 都要带它（不只是带工具调用的那条）──────
/// 一个轮次在 `input[]` 里可能是**多项**，Codex 实测的形状：
///
/// ```text
/// [1] reasoning            ← 这一轮的思考（只有一个）
/// [2] message  assistant   '我来扫描一下常见的开发工具。'   ← 同轮正文
/// [3] custom_tool_call     ← 同轮工具调用
/// ```
///
/// 这里的关键：**`[2]` 与 `[3]` 都要带同一份 reasoning**。上游把「连续的
/// assistant 消息」当同一个轮次核对，只给 `[3]` 挂、让 `[2]` 空着会被判
/// `reasoning_content_missing`（真实事故：43 条请求里唯一出现「连续 assistant」
/// 结构的那条就是唯一一次 400）。
///
/// 所以 `take()` 在**每条** assistant 类消息上都会调用，且**取走后不清空** ——
/// 本轮内后续的 assistant 消息还要接着用同一份思考。清空时机是「轮次结束」，
/// 由 [`PendingReasoning::end_turn`] 负责，而轮次边界就是**下一条 user 消息**。
///
/// ── 为什么只做「向后挂」 ────────────────────────────────────
/// Responses 的输出顺序固定是 reasoning 在前、它对应的 message /
/// function_call 在后（`response.output[]` 的顺序，客户端原样回传），
/// 所以只需要「暂存 → 本轮后续的 assistant 项取走」这一个方向。
///
/// 反方向（assistant 先到、reasoning 后到）**故意不做回填**：回填只能挂到
/// 「最后一条」assistant 上，而那一条很可能是**上一轮**的（例如
/// `… function_call → function_call_output → reasoning(属于下一轮) → …`），
/// 挂错轮次比丢掉更糟 —— 上游会认为这一轮带了别轮的思考。
///
/// 一直没有 assistant 可挂时**丢弃**（轮次结束时清空）：挂到 user / tool
/// 消息上会污染对话。
#[derive(Default)]
struct PendingReasoning {
    /// 本轮（或本轮尚未消费的那一段）的 reasoning 正文
    text: Option<String>,
    /// 本轮 reasoning 项上的 `encrypted_content`（store=false 的推理连续性
    /// 载体，Codex / Grok CLI 回传）。与正文分开挂载：正文按既有语义
    /// 「同一轮每条 assistant 都带」，加密体只挂**第一条**（9Router 同款 ——
    /// 同一加密体重复出现在多条消息上，上游会当成多段推理）。
    encrypted: Option<String>,
    /// 这段正文是否已经挂到过消息上。
    ///
    /// 用来区分「同一轮的第二个 reasoning 项」与「下一轮的第一个 reasoning 项」：
    /// 前者该与已有正文**拼接**，后者该**替换**掉它。
    /// 判据是「中间有没有 assistant 消息消费过」—— 消费过就说明上一段属于
    /// 上一轮（`reasoning → tool_call → reasoning` 这种形状里，两段 reasoning
    /// 分属两轮，拼在一起会把上一轮的思考带到这一轮，与挂错轮次同一类错误）。
    attached: bool,
}

impl PendingReasoning {
    /// 记下一段 reasoning。
    ///
    /// 上一段**已经被消费**时替换（新的一轮开始了）；否则拼接（同一轮里
    /// 模型拆成了多个 reasoning 项）。
    fn stash(&mut self, text: String) {
        if self.attached {
            self.text = Some(text);
            self.attached = false;
            return;
        }
        match self.text.as_mut() {
            Some(existing) => {
                existing.push('\n');
                existing.push_str(&text);
            }
            None => self.text = Some(text),
        }
    }

    /// 记下 reasoning 项携带的加密连续性载体（新 reasoning 项到来时覆盖旧值；
    /// 不动 `attached` —— 轮次归属由正文那一侧管理）
    fn stash_encrypted(&mut self, value: &Value) {
        if let Some(encrypted) = value.as_str().filter(|text| !text.is_empty()) {
            self.encrypted = Some(encrypted.to_string());
        }
    }

    /// 取走加密载体（**取走即清**：只挂本轮第一条 assistant 消息）
    fn take_encrypted(&mut self) -> Option<String> {
        self.encrypted.take()
    }

    /// 本轮要挂到 assistant 消息上的 reasoning（**不清空** —— 同一轮的每条
    /// assistant 消息都要带同一份，见结构体文档），同时记下「已被消费」
    fn attach(&mut self) -> Option<String> {
        let text = self.text.clone();
        if text.is_some() {
            self.attached = true;
        }
        text
    }

    /// 轮次结束（遇到新的 user / system 消息）：清掉本轮的 reasoning
    fn end_turn(&mut self) {
        self.text = None;
        self.encrypted = None;
        self.attached = false;
    }
}

/// 等待落地的工具图片（跨 input 项的暂存）。
///
/// ── 为什么图片不能留在 tool 消息里 ───────────────────────────
/// Chat 规范里 `tool` 消息的 content 只允许**文本** part，OpenAI 的校验原文：
/// `Invalid 'messages'. Image URLs are only allowed for messages with role
/// 'user', but this message with role 'tool' contains an image URL.`
/// 直接 400。所以工具带回来的图只能落到一条 user 消息上（这也正是 OpenAI
/// 社区给出的绕法），留在 tool 消息里等于把「静默丢语义」换成了「整条请求失败」。
///
/// ── 为什么要攒到本轮工具结果之后 ─────────────────────────────
/// 一轮里的多个工具结果是**连续**的 tool 消息，而 Chat 要求 assistant 的
/// `tool_calls` 被对应的 tool 消息接续应答：中间插任何消息，后面的
/// tool_call_id 就失去应答（严格上游判 11148 "tool calls and tool results
/// do not match"，见 `anthropic.rs` 里同一处硬约束的说明）。并行工具调用
/// （assistant 一条带多个 tool_calls，随后连续多个 tool 消息）必然踩中，
/// 所以攒到这一轮的工具结果全部落地之后再插一条。
///
/// ── 为什么不碰 [`PendingReasoning`] ──────────────────────────
/// 这条 user 消息是我们造的，不是客户端给的轮次边界。若顺手调
/// `end_turn()`，会把**已经暂存好、正要挂给下一条 assistant 的 reasoning**
/// 清掉（形状：`reasoning → function_call`，而 flush 恰恰发生在 function_call
/// 之前），上游照旧判 `reasoning_content_missing`。
#[derive(Default)]
struct PendingImages {
    /// 已归一成 Chat `image_url` 块的图片
    parts: Vec<Value>,
}

impl PendingImages {
    fn push(&mut self, part: Value) {
        self.parts.push(part);
    }

    /// 把攒下的图片落成一条 user 消息（没有图片时什么都不做）
    fn flush(&mut self, messages: &mut Vec<Value>) {
        if self.parts.is_empty() {
            return;
        }
        messages.push(json!({
            "role": "user",
            "content": Value::Array(std::mem::take(&mut self.parts)),
        }));
    }
}

/// 单个 input 项 → 零到一条 Chat 消息（追加进 `messages`）
///
/// `pending` 是跨项的 reasoning 暂存（见 [`PendingReasoning`]）：reasoning 项
/// 自己不产生消息，只把正文交给相邻的 assistant 项。
/// `images` 是跨项的工具图片暂存（见 [`PendingImages`]）：图片不能留在 tool
/// 消息里，要攒到本轮工具结果全部落地之后才成一条 user 消息。
fn push_input_item(
    messages: &mut Vec<Value>,
    item: &Value,
    pending: &mut PendingReasoning,
    images: &mut PendingImages,
    plan: &tool_plan::ToolPlan,
) -> Result<(), ConvertError> {
    let kind = string_field(item, "type").to_lowercase();
    // 除了工具结果本身，任何项都是「这一轮工具到此为止」的下线点
    if kind != "function_call_output" && kind != "custom_tool_call_output" {
        images.flush(messages);
    }
    match kind.as_str() {
        // 函数调用与其结果：合成 assistant(tool_calls) + tool 两条消息。
        // 上游要求 tool 消息必须紧跟对应的 assistant，所以这里一次推两条。
        "function_call" => {
            let call_id = call_id_of(item);
            // 命名空间工具的历史里，名字在 `name`、分组在 `namespace` 两个字段；
            // 给上游必须是展平后的名字，否则模型看到的工具名前后不一致
            let name = plan.call_name(item)?;
            let arguments = {
                let raw = json_text(item.get("arguments").unwrap_or(&Value::Null));
                if raw.is_empty() { "{}".to_string() } else { raw }
            };
            let mut call_message = tool_call_message(
                &call_id,
                &name,
                arguments,
                pending.attach(),
            );
            // 加密载体只挂本轮第一条 assistant（见 take_encrypted 的说明）
            if let Some(encrypted) = pending.take_encrypted() {
                if let Some(object) = call_message.as_object_mut() {
                    object.insert(FIELD_ENCRYPTED_CONTENT.to_string(), Value::String(encrypted));
                }
            }
            messages.push(call_message);
        }
        // 工具结果：文本进 tool 消息，图片攒起来另发（见 `PendingImages`）。
        // 两种工具结果的形态同构，只是输出字段都叫 `output`，合一个分支处理
        "function_call_output" | "custom_tool_call_output" => {
            let output = tool_output_parts(item.get("output"));
            for image in output.images {
                images.push(json!({
                    "type": "image_url",
                    "image_url": { "url": image_url_of(&image) },
                }));
            }
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id_of(item),
                // 只有图片时 `text` 是空串，占位文案理由见 [`TOOL_IMAGE_PLACEHOLDER`]
                "content": if output.text.is_empty() {
                    TOOL_IMAGE_PLACEHOLDER.to_string()
                } else {
                    output.text
                },
            }));
        }
        // 自由文本工具（custom）的调用与结果：形态与 function_call 同构，只是
        // 「参数」在 `input` 里而不是 `arguments`。必须还原成同一对消息，否则
        // 多轮里模型看不到自己上一步调过什么 —— 工具调用即便成功，第二轮也会
        // 退化成凭空重问。
        "custom_tool_call" => {
            let name = plan.call_name(item)?;
            // 两种来源都要认：客户端回传的原生形态是 `input` 裸文本；
            // 但历史若来自我们自己的回程（已降级），id 相同、字段也可能是
            // `arguments`。取到哪个用哪个，都不丢内容
            let raw = {
                let input = string_field(item, "input");
                if input.is_empty() {
                    json_text(item.get("arguments").unwrap_or(&Value::Null))
                } else {
                    input
                }
            };
            messages.push(tool_call_message(
                &call_id_of(item),
                &name,
                // 按降级时的约定包成 `{"input": "…"}`，与出站声明一致
                freeform::wrap_freeform_input(&raw),
                pending.attach(),
            ));
        }
        // reasoning 项：正文不属于任何一轮对话，但**不能丢** —— 它要挂到本轮的
        // assistant 消息上（见 [`PendingReasoning`]）。这里只暂存，
        // 由本轮后续的 message / function_call / custom_tool_call 消费
        "reasoning" => {
            if let Some(text) = reasoning_text_of(item) {
                pending.stash(text);
            }
            // 加密连续性载体（store=false 多轮，Codex / Grok CLI）同样暂存，
            // 由出站翻译（responses_outbound）恢复到发给 Responses 上游的
            // reasoning 项里；其它出口随 strip 剥离（严格上游会拒）
            pending.stash_encrypted(item.get("encrypted_content").unwrap_or(&Value::Null));
        }
        // Codex 多智能体使用 `agent_message` 传递子智能体上下文。
        // 保留可读文本与图片等内容块，丢弃 `encrypted_content` 等不透明载荷；
        // 仅在真正产出消息时结束本轮，避免纯加密项误清同一轮尚未挂载的思考上下文。
        "agent_message" => {
            let content = item
                .get("content")
                .or_else(|| item.get("message"))
                .or_else(|| item.get("text"))
                .unwrap_or(&Value::Null);
            let chat_content = agent_message_to_chat(content);
            if !content_text(&chat_content).is_empty() || content_is_structured(&chat_content) {
                messages.push(json!({ "role": "user", "content": chat_content }));
                pending.end_turn();
            } else if item.get("encrypted_content").is_some()
                || content_contains_encrypted(content)
            {
                logging::verbose(
                    "[Responses]",
                    "agent_message 仅包含加密上下文，转 Chat 上游时已跳过",
                );
            }
        }
        "input_text" | "text" => {
            messages.push(json!({ "role": "user", "content": string_field(item, "text") }));
            pending.end_turn();
        }
        "input_image" | "input_file" | "image_url" => {
            // 裸内容块（不在 message 里）：包成一条 user 消息
            messages.push(json!({ "role": "user", "content": [item.clone()] }));
            pending.end_turn();
        }
        // 工具声明项：不是对话内容，已经在 `tool_plan::plan_tools` 里
        // 提升成请求级工具声明。这里静默跳过 —— 落到下面的兜底分支会报一条
        // 误导性的「内容会缺一段」（它本来就不该出现在对话里）。
        // 注意这里必须写字面量：用常量名会被当成变量绑定，从而吞掉**所有**
        // 输入项（编译器只在有后续分支时才报 unreachable pattern）
        "additional_tools" => {}
        // 消息项（含 type 缺失/为 "message" 的常规形态）
        _ => {
            let role = {
                let raw = string_field(item, "role").to_lowercase();
                if raw == "developer" { "system".to_string() } else if raw.is_empty() { "user".to_string() } else { raw }
            };
            let content = item.get("content").or_else(|| item.get("text"));
            let Some(content) = content else {
                // 认不出的项在这里被丢掉。原实现直接 return，不报错也不记日志 ——
                // 一旦是工具相关的新类型（如 local_shell_call），症状就是「历史
                // 莫名其妙少了东西」，无从归因。宁可吵一点，也要留下类型名。
                let unknown = string_field(item, "type");
                if !unknown.is_empty() && unknown != "message" {
                    logging::log(
                        "[Responses]",
                        &format!("⚠️ 输入项类型 {unknown} 无法转换，已跳过（内容会缺一段）"),
                    );
                }
                return Ok(());
            };
            let content = content_to_chat(content, &role);
            // 空 assistant / user 消息要丢掉：上游对空消息的处理各家不一。
            // - assistant：Responses 的 reasoning-only 项会退化成空消息；
            // - user：Codex 多 agent 的 `agent_message` 可能只有加密载荷，
            //   过滤后什么都不剩。
            // `tool` 即使 content 为空也必须保留，否则会破坏
            // tool_call/result 配对。
            if matches!(role.as_str(), "assistant" | "user")
                && content_text(&content).is_empty()
                && !content_is_structured(&content)
            {
                return Ok(());
            }
            let mut message = Map::new();
            message.insert("role".to_string(), Value::String(role.clone()));
            message.insert("content".to_string(), content.clone());
            // assistant 项的 reasoning 有两个来源，**先看项内的、再拿本轮的**：
            //   - 项内的 `summary`：客户端把思考塞在同一条消息里时用这个；
            //   - 本轮暂存（`PendingReasoning`）：Codex 把 reasoning 作为**独立
            //     兄弟项**发来，转换时挂到本轮每条 assistant 消息上。
            //
            // 这里**只读 `summary`、绝不读 `content`** —— message 项的 `content`
            // 是**正文**（`{type:"output_text", text:…}`），把它当思考会让
            // `reasoning_content` 变成正文的副本。那是修过的真实 bug。
            //
            // 纯文本 assistant 消息**也要**带 reasoning（不是只给带工具调用的
            // 那条）：Codex 一轮里可能先发正文、再发工具调用，两条是**连续的
            // assistant 消息**，上游按轮次核对，缺任何一条都判
            // `reasoning_content_missing`（真实事故，见 [`PendingReasoning`]）。
            if role == "assistant" {
                let reasoning = summary_text_of(item).or_else(|| pending.attach());
                if let Some(reasoning) = reasoning {
                    message.insert("reasoning_content".to_string(), Value::String(reasoning));
                }
                // 加密载体只挂本轮第一条 assistant（见 take_encrypted 的说明）
                if let Some(encrypted) = pending.take_encrypted() {
                    message.insert(FIELD_ENCRYPTED_CONTENT.to_string(), Value::String(encrypted));
                }
            } else if role != "tool" {
                // 非 assistant、非 tool 的消息 = 上一轮结束：清掉本轮的 reasoning，
                // 免得它被挂到下一轮的 assistant 消息上（挂错轮次会 400）。
                // `tool` 结果**不算**轮次边界 —— 同一轮里工具结果之后还有
                // assistant 消息（那正是 Codex 的常规形状），reasoning 要接着用。
                pending.end_turn();
            }
            messages.push(Value::Object(message));
        }
    }
    Ok(())
}

/// 内容是否是结构化（数组且含非文本块）——用于判断「空消息」时不能只看文本
fn content_is_structured(content: &Value) -> bool {
    content_parts(content).iter().any(|part| {
        let kind = string_field(part, "type").to_lowercase();
        !matches!(kind.as_str(), "" | "text" | "input_text" | "output_text")
    })
}

/// 工具调用项 → Chat 的 assistant(tool_calls) 消息。
///
/// `reasoning` 是同轮次 reasoning 项的正文（见 [`PendingReasoning`]）：挂上它
/// 才能满足 thinking 模型「带 tools 时 reasoning_content 必须回传」的要求。
/// 为 None 时不写这个字段 —— 写空串与不写是两回事，上游对空串的判定各家不一。
fn tool_call_message(
    call_id: &str,
    name: &str,
    arguments: String,
    reasoning: Option<String>,
) -> Value {
    let mut message = Map::new();
    message.insert("role".to_string(), Value::String("assistant".to_string()));
    message.insert("content".to_string(), Value::Null);
    message.insert(
        "tool_calls".to_string(),
        json!([{
            "id": call_id,
            "type": "function",
            "function": { "name": name, "arguments": arguments },
        }]),
    );
    if let Some(reasoning) = reasoning {
        message.insert("reasoning_content".to_string(), Value::String(reasoning));
    }
    Value::Object(message)
}

/// **一个 `reasoning` 项**的正文（`summary` 优先，退到 `content`）。
///
/// 只给 `reasoning` 项用 —— 那个类型的 `content` 确实是思考正文。
/// **绝不能拿它读普通 `message` 项**：message 的 `content` 是对话正文，
/// 读出来会让 `reasoning_content` 变成正文的副本（见 [`summary_text_of`]）。
fn reasoning_text_of(item: &Value) -> Option<String> {
    summary_text_of(item).or_else(|| text_blocks_of(item.get("content")))
}

/// **`message` 项**的思考正文：只认 `summary`，绝不回退到 `content`。
///
/// ── 为什么这个区分是必需的（真实事故）────────────────────────
/// 两条协议里「正文」与「思考」的字段位置不同：
///   - `message` 项：`content: [{type:"output_text", text:"正文"}]`，无 `summary`；
///   - `reasoning` 项：`summary: [{type:"summary_text", text:"思考"}]`。
///
/// 早先这里共用了一个「summary 优先、退到 content」的读法，于是**纯文本
/// assistant 轮次**（message 项）把正文读成了思考，转换结果里
/// `reasoning_content` 与 `content` 一模一样。后果不是「多带了一份无害的
/// 数据」：DeepSeek 的 thinking 校验按轮次核对 reasoning，这一轮的思考被
/// 认成错的，紧接着那条真正需要 reasoning 的工具调用轮次反而拿不到它
/// （reasoning 项在文本项之前到达，被文本项先消费掉了），上游照样回
/// `400 reasoning_content_missing`。
fn summary_text_of(item: &Value) -> Option<String> {
    text_blocks_of(item.get("summary"))
}

/// 一个块数组里的 `text` 拼接（空数组 / 非数组 / 全空文本都给 None）
fn text_blocks_of(blocks: Option<&Value>) -> Option<String> {
    let parts = blocks.and_then(Value::as_array)?;
    let text: String = parts
        .iter()
        .map(|part| string_field(part, "text"))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() { None } else { Some(text) }
}

fn agent_message_to_chat(content: &Value) -> Value {
    if content.is_object() {
        return content_to_chat(&Value::Array(vec![content.clone()]), "user");
    }
    content_to_chat(content, "user")
}

fn content_contains_encrypted(content: &Value) -> bool {
    match content {
        Value::Array(parts) => parts.iter().any(content_contains_encrypted),
        Value::Object(object) => {
            string_field(content, "type").eq_ignore_ascii_case("encrypted_content")
                || object.get("content").is_some_and(content_contains_encrypted)
        }
        _ => false,
    }
}

/// 工具输出拆出来的两部分（见 [`tool_output_parts`]）
pub(super) struct ToolOutput {
    /// 文本部分（可能为空串 —— 只有图片时由调用方决定补什么）
    pub(super) text: String,
    /// 图片块（原始块，调用方按目标协议转形态；url 取不到的已剔除）
    pub(super) images: Vec<Value>,
}

/// 工具输出 → 文本 + 图片块。
///
/// ── 为什么必须拆开（真实事故，issue #76）──────────────────────
/// Codex 的 `view_image` 把图片放在 `function_call_output.output` 的**数组**里：
/// `[{type:"input_image", image_url:"data:image/png;base64,…"}]`
/// （openai/codex 的 `FunctionCallOutputContentItem`；OpenAI 官方 schema 里
/// `output` 也定义为 `String | Array[ResponseInputText | ResponseInputImage | …]`）。
/// 原实现把整个数组用 `json_text` 拍平成 JSON **文本**塞进 tool 消息，两层后果：
///
///   1. 上游把 base64 当正文分词 —— 实测 token ≈ 字符数 × 0.69，一张 400KB 的
///      截图就涨十几万 token，四张图能把 1M 上下文顶爆（报告的 325k → 973k）；
///   2. 更致命的是模型**看不到图**，只看得到一坨 base64 —— 它会照上下文编一个
///      答案出来，`view_image` 静默失效。
///
/// 所以图片必须单独拿出来（Chat 侧的落点见 [`PendingImages`]），文本照旧。
///
/// `pub(super)`：出站方向（`responses_outbound`）把 chat 的 tool 消息折回
/// `function_call_output` 时用同一口径，两处各写一份迟早分叉。
pub(super) fn tool_output_parts(output: Option<&Value>) -> ToolOutput {
    let Some(output) = output else {
        return text_only("(empty)".to_string());
    };
    match output {
        Value::String(text) => {
            if text.is_empty() { text_only("(empty)".to_string()) } else { text_only(text.clone()) }
        }
        Value::Null => text_only("(empty)".to_string()),
        Value::Array(parts) => {
            let images: Vec<Value> = parts
                .iter()
                .filter(|part| is_image_part(part) && !image_url_of(part).is_empty())
                .cloned()
                .collect();
            let text = content_text(output);
            if text.is_empty() && images.is_empty() {
                // 一个块都认不出（例如只有音频）：保持原来的拍平兜底，
                // 免得整段输出凭空消失
                return text_only(json_text(output));
            }
            report_unknown_parts(parts);
            ToolOutput { text, images }
        }
        // 结构化输出（对象/数字等）：Chat 侧没有更好的表达，照旧拍平
        other => text_only(json_text(other)),
    }
}

fn text_only(text: String) -> ToolOutput {
    ToolOutput { text, images: Vec::new() }
}

/// 是不是图片块（Responses 的 `input_image` 与 Chat 的 `image_url` 都认）
fn is_image_part(part: &Value) -> bool {
    matches!(
        string_field(part, "type").to_lowercase().as_str(),
        "input_image" | "image_url"
    )
}

/// 记一条「工具输出里有表达不了的块」详细日志。
///
/// 与认不出的输入项同一取向（见 `push_input_item` 兜底分支）：宁可吵一点，
/// 也要让「历史里莫名其妙少了东西」有据可查。
fn report_unknown_parts(parts: &[Value]) {
    let unknown: Vec<String> = parts
        .iter()
        .filter(|part| {
            !part.is_string()
                && !matches!(
                    string_field(part, "type").to_lowercase().as_str(),
                    "text" | "input_text" | "output_text" | "input_image" | "image_url"
                )
        })
        .map(|part| {
            let kind = string_field(part, "type");
            if kind.is_empty() { "(缺 type)".to_string() } else { kind }
        })
        .collect();
    if !unknown.is_empty() {
        logging::log(
            "[Responses]",
            &format!("⚠️ 工具输出里的 {} 块跨协议表达不了，已丢弃", unknown.join(" / ")),
        );
    }
}

/// 调用 id：`call_id` 优先，退到 `id`，都没有则生成一个
fn call_id_of(item: &Value) -> String {
    let call_id = string_field(item, "call_id");
    if !call_id.is_empty() {
        return call_id;
    }
    let id = string_field(item, "id");
    if !id.is_empty() {
        return id;
    }
    random_id("call")
}

/// Responses 内容块 → Chat content（字符串或块数组）。
///
/// 纯文本时**降级成字符串**：Chat 的 content 允许字符串，而字符串形态对上游
/// 更友好（部分上游对块数组的处理不完整），也与「客户端本来就想说一句话」等价。
fn content_to_chat(content: &Value, role: &str) -> Value {
    if let Some(text) = content.as_str() {
        return Value::String(text.to_string());
    }
    let parts = content_parts(content);
    if parts.is_empty() {
        return Value::String(String::new());
    }
    let mut out: Vec<Value> = Vec::new();
    let mut only_text = true;
    for part in parts {
        if let Some(text) = part.as_str() {
            out.push(json!({ "type": "text", "text": text }));
            continue;
        }
        let kind = string_field(part, "type").to_lowercase();
        match kind.as_str() {
            "text" | "input_text" | "output_text" => {
                out.push(json!({ "type": "text", "text": string_field(part, "text") }));
            }
            "input_image" | "image_url" => {
                only_text = false;
                let url = image_url_of(part);
                out.push(json!({ "type": "image_url", "image_url": { "url": url } }));
            }
            // Responses 的 `encrypted_content` 是 Codex 等客户端回传的加密
            // 推理/上下文块，不是普通消息内容。Chat Completions 上游只认
            // `text` / `image_url` / `file`，把它留在 `content[]` 会被严格
            // 反序列化器直接拒绝（400/422），所以这里显式丢弃。合法的
            // reasoning 顶层 `encrypted_content` 已由 `PendingReasoning`
            // 暂存到 `_wb_encrypted_content`，不受此处影响。
            "encrypted_content" => {}
            // 文件/音频/视频：Chat 侧没有统一表达，转成文本占位会让模型看到
            // 一段无意义的 JSON —— 这里保留原始块，由上游自己决定认不认
            _ => {
                only_text = false;
                out.push(part.clone());
            }
        }
    }
    // 只剩 `encrypted_content` 等不可转发块时返回空串，随后由
    // `push_input_item` 丢弃整条空消息。
    if out.is_empty() {
        return Value::String(String::new());
    }
    // 只有一个文本块时降级成字符串（与上面同理由）
    if only_text && out.len() == 1 {
        if let Some(text) = out[0].get("text").and_then(Value::as_str) {
            return Value::String(text.to_string());
        }
    }
    let _ = role;
    Value::Array(out)
}

/// 图片块的 url（`image_url` 可以是字符串或 `{url}` 对象）
///
/// `pub(super)`：出站方向（`responses_outbound`）把 chat 的 image_url 块折成
/// `input_image` 时取的是同一个值，口径共用一处。
pub(super) fn image_url_of(part: &Value) -> String {
    let source = part.get("image_url").unwrap_or(part);
    match source {
        Value::String(url) => url.clone(),
        other => string_field(other, "url"),
    }
}

/// Responses 工具 → Chat 工具（扁平 → 嵌套 `function`）
fn tool_to_chat(tool: &Value) -> Option<Value> {
    // 字符串形态的工具名（`tools: ["web_search"]`）：不是 function，丢掉
    if tool.is_string() {
        return None;
    }
    // 已经嵌套好的（客户端混用两种形态）：原样保留
    if tool_plan::is_nested_function(tool) {
        return Some(tool.clone());
    }
    let kind = string_field(tool, "type").to_lowercase();
    if kind != "function" && !kind.is_empty() {
        // 非 function 类型：上游的 Chat 接口不认，丢掉而不是发过去让上游报错
        // —— 客户端要的是「能跑」，不是「原样报错」。
        // custom（freeform）也落在这里，但调用方会先把它捞去降级
        // （见 `chat_from_responses` 的工具循环），不会真的丢。
        return None;
    }
    tool_plan::nested_from_flat(tool)
}

/// Responses 的 tool_choice → Chat 的 tool_choice
fn tool_choice_to_chat(choice: &Value, plan: &tool_plan::ToolPlan) -> Result<Value, ConvertError> {
    if let Some(text) = choice.as_str() {
        return Ok(match text {
            "auto" | "none" | "required" => choice.clone(),
            _ => Value::String(plan.call_name(&json!({ "name": text }))?),
        });
    }
    let name = plan.call_name(choice)?;
    if !name.is_empty() {
        return Ok(json!({ "type": "function", "function": { "name": name } }));
    }
    Ok(choice.clone())
}

/// 一次工具调用 → Responses 的 output item。
///
/// 两件事都由 `plan` 决定：
///   · 名字原本是 custom（自由文本）→ 输出 `custom_tool_call`，参数是裸文本
///     `input` 而不是 `arguments` JSON。类型给错的话，Codex 会把自由文本当成
///     JSON 参数去解析，工具照样跑不起来；
///   · 名字来自命名空间 → 补回 `namespace` 字段并把 `name` 还原成原名。Codex
///     的工具路由按 `{name, namespace}` 精确查表，缺了它直接报
///     `unsupported call`。
///
/// `call_id` 由调用方给（上游的真实 id，或自造兜底）：三个回程出口
/// （非流式 / 流式 / 聚合）共用这一处口径，避免各写各的、日后只改一处。
fn tool_call_item(name: &str, call_id: &str, arguments: &str, plan: &tool_plan::ToolPlan) -> Value {
    let item = if plan.is_custom(name) {
        json!({
            "type": "custom_tool_call",
            "id": random_id("ctc"),
            "status": "completed",
            "call_id": call_id,
            "name": name,
            "input": freeform::unwrap_freeform_input(arguments),
        })
    } else {
        json!({
            "type": "function_call",
            "id": random_id("fc"),
            "status": "completed",
            "call_id": call_id,
            "name": name,
            "arguments": arguments,
        })
    };
    tool_plan::restore_call(item, name, plan)
}

/// Responses 的 `text.format` → Chat 的 `response_format`
fn format_to_chat(format: &Value) -> Value {
    let kind = string_field(format, "type");
    if kind != "json_schema" {
        return format.clone();
    }
    // Responses 是扁平的 `{type, name, schema, strict}`，
    // Chat 要 `{type, json_schema:{name, schema, strict}}`
    let mut inner = Map::new();
    for key in ["name", "description", "schema", "strict"] {
        if let Some(value) = format.get(key).filter(|value| is_truthy(value)) {
            inner.insert(key.to_string(), value.clone());
        }
    }
    json!({ "type": "json_schema", "json_schema": Value::Object(inner) })
}

// ─── 响应：Chat → Responses（非流式）─────────────────────────

/// Chat 的 `chat.completion` → Responses 的 `response` 对象。
///
/// `request` 是**原始的 Responses 请求体**：回程要把一批请求侧字段
/// （instructions / temperature / tools / …）如实回显，客户端据此确认
/// 「我发的参数被接受了」。
pub fn responses_from_chat(
    chat: &Value,
    model: &str,
    request: &Value,
    reasoning_collapse: bool,
) -> Value {
    let plan = tool_plan::plan_tools(request);
    let choice = chat.pointer("/choices/0");
    let message = choice.and_then(|choice| choice.get("message")).cloned().unwrap_or(Value::Null);
    let finish = choice
        .and_then(|choice| choice.get("finish_reason"))
        .map(string_value)
        .unwrap_or_default();

    let mut output: Vec<Value> = Vec::new();
    // 上游把失败写在 `finish_reason` 里时（如 ZCode 活动套餐通道的
    // `network_error`）不能落成 `completed`，也不能把残缺正文或工具调用
    // 放进可执行的 `output` 列表 —— 判据与流式的 `ResponsesStream::finish`
    // 保持一致（`finish_failure` 命中时 `output` 为空、写 `status: failed`
    // 与 `error`）。
    let failure = finish_failure(Some(&finish));
    let incomplete = responses_phase::incomplete_reason(Some(&finish));
    let mut output_text = String::new();
    if failure.is_none() {
        let reasoning = {
            let from_field = string_field(&message, "reasoning_content");
            if from_field.is_empty() { string_field(&message, "reasoning") } else { from_field }
        };
        if !reasoning.is_empty() {
            output.push(json!({
                "type": "reasoning",
                "id": random_id("rs"),
                "summary": [{ "type": "summary_text", "text": reasoning }],
            }));
        }
        let text = content_text(message.get("content").unwrap_or(&Value::Null));
        let tool_calls = message.get("tool_calls").and_then(Value::as_array).filter(|calls| !calls.is_empty());
        // 没有工具调用时始终给一条 message 项（哪怕文本为空）：
        // 客户端的 `output_text` 解析依赖它存在，缺失会被当成「响应损坏」
        if !text.is_empty() || tool_calls.is_none() {
            let mut item = json!({
                "type": "message",
                "id": random_id("msg"),
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text, "annotations": [], "logprobs": [] }],
            });
            if reasoning_collapse {
                responses_phase::apply(&mut item, responses_phase::message_phase(
                    Some(&finish), tool_calls.is_some(),
                    responses_phase::response_is_successful(chat) && responses_phase::response_is_successful(&message),
                ));
            }
            output.push(item);
        }
        if let Some(calls) = tool_calls {
            for call in calls {
                let name = call.pointer("/function/name").map(string_value).unwrap_or_default();
                let arguments = call
                    .pointer("/function/arguments")
                    .map(json_text)
                    .unwrap_or_else(|| "{}".to_string());
                let call_id = {
                    let raw = string_field(call, "id");
                    if raw.is_empty() { random_id("call") } else { raw }
                };
                output.push(tool_call_item(&name, &call_id, &arguments, &plan));
            }
        }
        output_text = text;
    }

    let status = if failure.is_some() {
        "failed"
    } else if incomplete.is_some() {
        "incomplete"
    } else {
        "completed"
    };
    let created = chat
        .get("created")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| logging::now_ms() / 1000);
    let id = {
        let raw = string_field(chat, "id");
        if raw.is_empty() { random_id("resp") } else { raw }
    };
    let mut body = response_envelope(
        &id,
        model,
        status,
        output,
        usage_to_responses(chat.get("usage")),
        request,
        created,
        incomplete,
    );
    if let Some((code, message)) = failure {
        if let Some(map) = body.as_object_mut() {
            map.insert(
                "error".to_string(),
                json!({ "code": code, "message": message }),
            );
        }
    }
    if let Some(map) = body.as_object_mut() {
        // output_text 是官方 SDK 的便捷字段（把所有 message 项的文本拼起来）
        map.insert("output_text".to_string(), Value::String(output_text));
    }
    body
}

/// Responses 响应体的信封（流式的 `response.completed` 也用同一个构造器）
#[allow(clippy::too_many_arguments)]
pub fn response_envelope(
    id: &str,
    model: &str,
    status: &str,
    output: Vec<Value>,
    usage: Value,
    request: &Value,
    created: i64,
    incomplete_reason: Option<&str>,
) -> Value {
    // 请求侧字段如实回显（缺省值与官方文档一致）
    let passthrough = |key: &str, fallback: Value| -> Value {
        request.get(key).filter(|value| !value.is_null()).cloned().unwrap_or(fallback)
    };
    let reasoning_effort = request
        .pointer("/reasoning/effort")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let reasoning_summary = request
        .pointer("/reasoning/summary")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "status": status,
        "completed_at": if status == "completed" { Value::from(logging::now_ms() / 1000) } else { Value::Null },
        "background": false,
        "error": Value::Null,
        "incomplete_details": match incomplete_reason {
            Some(reason) => json!({ "reason": reason }),
            None => Value::Null,
        },
        "instructions": passthrough("instructions", Value::Null),
        "max_output_tokens": passthrough("max_output_tokens", Value::Null),
        "max_tool_calls": passthrough("max_tool_calls", Value::Null),
        "model": model,
        "output": output,
        "parallel_tool_calls": passthrough("parallel_tool_calls", Value::Bool(true)),
        "previous_response_id": Value::Null,
        "reasoning": { "effort": reasoning_effort, "summary": reasoning_summary },
        "store": false,
        "temperature": passthrough("temperature", Value::from(1)),
        "text": passthrough("text", json!({ "format": { "type": "text" } })),
        "tool_choice": passthrough("tool_choice", Value::String("auto".to_string())),
        "tools": request.get("tools").filter(|value| value.is_array()).cloned().unwrap_or_else(|| json!([])),
        "top_logprobs": passthrough("top_logprobs", Value::from(0)),
        "top_p": passthrough("top_p", Value::from(1)),
        "truncation": passthrough("truncation", Value::String("disabled".to_string())),
        "usage": usage,
        "user": passthrough("user", Value::Null),
        "metadata": passthrough("metadata", json!({})),
    })
}

/// Chat 的 usage → Responses 的 usage（字段名与明细结构都不同）
/// `finish_reason` 里的**失败信号** → `(code, 可读文案)`；`None` = 不是失败信号。
///
/// 目前只认 ZCode 活动套餐通道的 `network_error`（实测 2026-09-30：思考吃光
/// 输出额度、上游内部熔断等情形会回它，而 HTTP 状态仍是 200、正文是空的）。
///
/// 这张表要**短而准**：认不出的取值继续按既有语义走（`length` →
/// `max_output_tokens`、`content_filter` → `content_filter`、其余 → `completed`）。
/// 把「没见过的值」一律判失败会误伤正常上游的扩展取值 —— 那类取值的正确处置
/// 是补进这张表，而不是放宽判据。
fn finish_failure(finish_reason: Option<&str>) -> Option<(&'static str, String)> {
    match finish_reason? {
        "network_error" => Some((
            "upstream_network_error",
            "上游报告 network_error：请求已到达上游但没有可用结果。\
             套餐池（Start Plan）通道上最常见的原因是思考预算吃光了输出额度（正文因此为空，\
             重试前请调高 max_tokens 或降低思考档位）；也可能是上游瞬时故障，\
             可直接重试。"
                .to_string(),
        )),
        _ => None,
    }
}

pub fn usage_to_responses(usage: Option<&Value>) -> Value {
    usage.and_then(super::usage::TokenUsage::from_chat)
        .map(|tokens| tokens.responses()).unwrap_or(Value::Null)
}

// ─── 流式：Chat SSE → Responses SSE ─────────────────────────

/// Chat 的 SSE 字节流 → Responses 的 SSE 字节流（状态机）。
///
/// ── Responses 流的事件顺序（客户端按这个顺序解析）───────────
///   response.created
///   response.output_item.added（每个 output 项一次）
///   response.content_part.added（message 项才有）
///   response.output_text.delta / response.function_call_arguments.delta（增量）
///   response.output_text.done / …（收尾）
///   response.output_item.done
///   response.completed（带完整 response 对象）
///
/// 顺序错乱会让官方 SDK 报「事件顺序非法」，所以下面的 `open_text` /
/// `close_text` / `open_tool` 严格维护「同一时刻只有一个项在写」。
pub struct ResponsesStream {
    buffer: SseLineBuffer,
    /// 下发给客户端的 response id（取上游首个 chunk 的 id，兜底自造）
    response_id: String,
    created: i64,
    model: String,
    request: Value,
    /// 请求里声明为 custom（freeform）的工具名：命中时工具项要发
    /// `custom_tool_call` 与 `response.custom_tool_call_input.*`，
    /// 而不是 `function_call` 与 `response.function_call_arguments.*`
    plan: tool_plan::ToolPlan,
    /// 事件序号（Responses 要求每个事件带单调递增的 sequence_number）
    sequence: i64,
    created_sent: bool,
    finished: bool,
    /// 文本项是否已打开 + 它的 output_index / item_id
    text_open: bool,
    text_index: i64,
    text_id: String,
    text: String,
    /// 思考尚未转入正文前暂存的纯换行分片，防止未开启全局保活剥除时拆断思考项
    pending_leading_newlines: String,
    /// 思考项（reasoning）：先于文本出现，遇到文本或工具时要先收尾
    reasoning_open: bool,
    reasoning_closed: bool,
    reasoning_index: i64,
    reasoning_id: String,
    reasoning: String,
    /// 工具调用：按上游给的 index 累积（同一 index 的分片属于同一次调用）
    tools: std::collections::BTreeMap<i64, ToolAccum>,
    /// 下一个可用的 output_index
    next_index: i64,
    usage: Option<Value>,
    finish_reason: Option<String>,
    saw_done: bool,
    phase_eligible: bool,
    /// 已完成的 output 项（收尾时按 output_index 排序进 response.output）
    output_items: Vec<(i64, Value)>,
    /// 是否给助手消息补 `phase` 阶段标记（设置「第三方模型回答完自动折叠过程」）
    reasoning_collapse: bool,
}

#[derive(Default)]
struct ToolAccum {
    index: i64,
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
    announced: bool,
}

/// 收尾阶段一个工具的定稿（`close_tools` 用）。
///
/// 单独开一个结构体而不是元组：字段已有六个，元组下标读起来谁是谁全靠数。
struct ToolFinal {
    index: i64,
    item_id: String,
    call_id: String,
    name: String,
    announced: bool,
    item: Value,
}

impl ResponsesStream {
    pub fn new(model: &str, request: &Value, reasoning_collapse: bool) -> Self {
        Self {
            buffer: SseLineBuffer::new(),
            response_id: random_id("resp"),
            created: logging::now_ms() / 1000,
            model: model.to_string(),
            request: request.clone(),
            plan: tool_plan::plan_tools(request),
            sequence: 0,
            created_sent: false,
            finished: false,
            text_open: false,
            text_index: -1,
            text_id: String::new(),
            text: String::new(),
            pending_leading_newlines: String::new(),
            reasoning_open: false,
            reasoning_closed: false,
            reasoning_index: -1,
            reasoning_id: String::new(),
            reasoning: String::new(),
            tools: std::collections::BTreeMap::new(),
            next_index: 0,
            usage: None,
            finish_reason: None,
            saw_done: false,
            phase_eligible: true,
            output_items: Vec::new(),
            reasoning_collapse,
        }
    }

    /// 吃一段上游字节，吐出要下发的 SSE 字节
    pub fn push(&mut self, chunk: &[u8]) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        for payload in self.buffer.push(chunk) {
            match payload {
                None => {
                    self.saw_done = true;
                    out.extend(self.finish());
                }
                Some(data) => match serde_json::from_str::<Value>(&data) {
                    Ok(value) => out.extend(self.consume(&value)),
                    Err(_) => self.phase_eligible = false,
                },
            }
        }
        out
    }

    /// 上游流结束（没有 [DONE] 时的兜底收尾）
    pub fn finish(&mut self) -> Vec<bytes::Bytes> {
        if self.finished {
            return Vec::new();
        }
        // 先冲刷缓冲里残留的最后一帧
        let mut out = Vec::new();
        for payload in self.buffer.finish() {
            match payload {
                None => self.saw_done = true,
                Some(data) => match serde_json::from_str::<Value>(&data) {
                    Ok(value) => out.extend(self.consume(&value)),
                    Err(_) => self.phase_eligible = false,
                },
            }
        }
        if self.finished {
            return out;
        }
        self.finished = true;
        out.extend(self.emit_created());
        // 上游把失败写在 `finish_reason` 里时**如实失败**，不要落进「成功但空」。
        // ZCode 的活动套餐通道在思考吃光输出额度这类情形下回
        // `finish_reason:"network_error"`，它既不是 `length` 也不是
        // `content_filter` —— 按「未知取值 = completed」处理的话，客户端收到的
        // 是一个 `status:"completed"`、`output` 为空的响应（issue #52「200 但
        // 回复为空」的表象），排查时也看不出上游其实报了错。
        if let Some((code, message)) = finish_failure(self.finish_reason.as_deref()) {
            let mut failed = response_envelope(
                &self.response_id,
                &self.model,
                "failed",
                Vec::new(),
                usage_to_responses(self.usage.as_ref()),
                &self.request,
                self.created,
                None,
            );
            if let Some(map) = failed.as_object_mut() {
                map.insert(
                    "error".to_string(),
                    json!({ "code": code, "message": message }),
                );
            }
            out.push(self.event(
                "error",
                json!({ "code": code, "message": message, "param": Value::Null }),
            ));
            out.push(self.event("response.failed", json!({ "response": failed })));
            return out;
        }
        out.extend(self.close_reasoning());
        // 上游什么都没给（空流），或只暂存了纯换行正文：补一条 message 项，否则客户端解析不到 output
        if !self.text_open && self.tools.is_empty() {
            out.extend(self.open_text());
        }
        if self.text_open && !self.pending_leading_newlines.is_empty() {
            let prefix = std::mem::take(&mut self.pending_leading_newlines);
            out.extend(self.push_text_delta(&prefix));
        }
        let incomplete = responses_phase::incomplete_reason(self.finish_reason.as_deref());
        let phase = responses_phase::message_phase(
            self.finish_reason.as_deref(), !self.tools.is_empty(), self.saw_done && self.phase_eligible,
        );
        out.extend(self.close_text(phase));
        out.extend(self.close_tools());
        let output: Vec<Value> = {
            let mut items = self.output_items.clone();
            items.sort_by_key(|(index, _)| *index);
            items.into_iter().map(|(_, item)| item).collect()
        };
        let status = if incomplete.is_some() { "incomplete" } else { "completed" };
        let response = response_envelope(
            &self.response_id,
            &self.model,
            status,
            output,
            usage_to_responses(self.usage.as_ref()),
            &self.request,
            self.created,
            incomplete,
        );
        out.push(self.event("response.completed", json!({ "response": response })));
        out
    }

    /// 一个上游 Chat chunk → 零到多个 Responses 事件
    fn consume(&mut self, chunk: &Value) -> Vec<bytes::Bytes> {
        if self.finished {
            return Vec::new();
        }
        self.phase_eligible &= responses_phase::response_is_successful(chunk);
        let mut out = Vec::new();
        // 上游错误帧：转成 Responses 的 error + response.failed
        if let Some(error) = chunk.get("error").filter(|value| is_truthy(value)) {
            self.finished = true;
            out.extend(self.emit_created());
            let message = {
                let text = string_field(error, "message");
                if text.is_empty() { string_value(error) } else { text }
            };
            let code = error.get("code").filter(|value| is_truthy(value)).cloned().unwrap_or(Value::Null);
            out.push(self.event(
                "error",
                json!({ "code": code, "message": message, "param": Value::Null }),
            ));
            let mut failed = response_envelope(
                &self.response_id,
                &self.model,
                "failed",
                Vec::new(),
                usage_to_responses(self.usage.as_ref()),
                &self.request,
                self.created,
                None,
            );
            if let Some(map) = failed.as_object_mut() {
                map.insert(
                    "error".to_string(),
                    json!({ "code": code, "message": message }),
                );
            }
            out.push(self.event("response.failed", json!({ "response": failed })));
            return out;
        }
        if let Some(id) = chunk.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            if !self.created_sent {
                self.response_id = id.to_string();
                if let Some(created) = chunk.get("created").and_then(Value::as_i64).filter(|created| *created > 0) {
                    self.created = created;
                }
            }
        }
        if let Some(usage) = chunk.get("usage").filter(|value| value.is_object()) {
            super::usage::merge_chat(&mut self.usage, usage);
        }
        let choice = chunk.pointer("/choices/0");
        if let Some(finish) = choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            self.finish_reason = Some(finish.to_string());
        }
        out.extend(self.emit_created());
        let Some(delta) = choice.and_then(|choice| choice.get("delta")) else {
            return out;
        };
        // 思考增量
        let reasoning = {
            let from_field = string_field(delta, "reasoning_content");
            if from_field.is_empty() { string_field(delta, "reasoning") } else { from_field }
        };
        if !reasoning.is_empty() {
            // 思考仍在继续时，此前在思考期暂存的纯换行分片只是保活噪声，直接清掉以免拆断思考。
            if !self.text_open && self.reasoning_open && !self.reasoning_closed {
                self.pending_leading_newlines.clear();
            }
            // 若前一段思考已关闭，先收尾打开的正文再开新的 reasoning 项，避免向已完结项续发 delta。
            if self.reasoning_closed {
                let phase = if self.reasoning_collapse { Some("commentary") } else { None };
                out.extend(self.close_text(phase));
                self.reasoning_open = false;
                self.reasoning_closed = false;
                self.reasoning.clear();
            }
            out.extend(self.open_reasoning());
            self.reasoning.push_str(&reasoning);
            out.push(self.event(
                "response.reasoning_summary_text.delta",
                json!({
                    "output_index": self.reasoning_index,
                    "item_id": self.reasoning_id,
                    "summary_index": 0,
                    "delta": reasoning,
                }),
            ));
        }
        // 正文增量：思考必须先收尾（同一时刻只能有一个项在写）；思考期暂存纯换行以防保活帧拆断思考
        if let Some(text) = delta.get("content").and_then(Value::as_str).filter(|text| !text.is_empty()) {
            if !self.text_open && self.reasoning_open && !self.reasoning_closed && is_newline_only(text) {
                self.pending_leading_newlines.push_str(text);
            } else {
                let prefix = std::mem::take(&mut self.pending_leading_newlines);
                out.extend(self.close_reasoning());
                out.extend(self.open_text());
                if !prefix.is_empty() {
                    out.extend(self.push_text_delta(&prefix));
                }
                out.extend(self.push_text_delta(text));
            }
        }
        // 工具调用增量
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                out.extend(self.consume_tool(call));
            }
        }
        out
    }

    fn consume_tool(&mut self, call: &Value) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        let key = call.get("index").and_then(Value::as_i64).unwrap_or(0);
        // 工具调用与正文互斥：丢弃尚未转正文的纯换行保活暂存，再把文本与思考收尾
        self.pending_leading_newlines.clear();
        out.extend(self.close_reasoning());
        // 有工具调用时，已经写出的正文属于过程说明，阶段补 commentary
        out.extend(self.close_text(Some("commentary")));

        // ── 状态更新与事件构造**分两段**写 ──────────────────────────
        // 事件构造要动 `self.sequence`，而状态更新要借 `self.tools`。
        // 两者是不同字段，但写成「借用未结束就调 `&mut self` 的方法」会被
        // 借用检查拒绝 —— 所以状态更新收在一个块里（借用随块结束），
        // 块外只留值，再拼事件。
        let (index, item_id, call_id, name, announced_now, buffered) = {
            if !self.tools.contains_key(&key) {
                let next = self.next_index;
                self.next_index += 1;
                self.tools.insert(
                    key,
                    ToolAccum {
                        index: next,
                        item_id: random_id("fc"),
                        call_id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                        announced: false,
                    },
                );
            }
            let Some(tool) = self.tools.get_mut(&key) else {
                return out;
            };
            if let Some(id) = call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                tool.call_id = id.to_string();
            }
            if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                if !name.is_empty() {
                    tool.name = name.to_string();
                }
            }
            if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str) {
                tool.arguments.push_str(arguments);
            }
            // 首次拿到名字才能宣告这一项（宣告要带 name）
            let announced_now = !tool.announced && !tool.name.is_empty();
            if announced_now {
                if tool.call_id.is_empty() {
                    tool.call_id = random_id("call");
                }
                // custom 项的 id 前缀与 function 不同（ctc_ vs fc_），而这里
                // 是唯一能改的时刻：宣告之后 item_id 已经在事件里发出去，
                // 再改就对不上了
                if self.plan.is_custom(&tool.name) {
                    tool.item_id = random_id("ctc");
                }
                tool.announced = true;
            }
            (
                tool.index,
                tool.item_id.clone(),
                tool.call_id.clone(),
                tool.name.clone(),
                announced_now,
                tool.arguments.clone(),
            )
        };

        let is_custom = self.plan.is_custom(&name);
        if announced_now {
            // 自由文本工具的「参数」是裸文本 input，item 形态与 function 不同
            // —— 见官方 custom_tool_call 项的定义
            let item = if is_custom {
                json!({
                    "type": "custom_tool_call",
                    "id": item_id,
                    "status": "in_progress",
                    "call_id": call_id,
                    "name": name,
                    "input": "",
                })
            } else {
                json!({
                    "type": "function_call",
                    "id": item_id,
                    "status": "in_progress",
                    "call_id": call_id,
                    "name": name,
                    "arguments": "",
                })
            };
            // 命名空间工具要在这里就带上 `namespace`：客户端在**宣告时**就按
            // `{name, namespace}` 建路由，等到收尾才补已经晚了
            let item = tool_plan::restore_call(item, &name, &self.plan);
            out.push(response_event(
                &mut self.sequence,
                "response.output_item.added",
                json!({ "output_index": index, "item": item }),
            ));
            // 宣告前已攒下的参数要补发（名字与参数可能同一帧到达）
            if !buffered.is_empty() {
                out.extend(self.tool_delta_event(index, &item_id, &call_id, &name, &buffered, is_custom));
            }
        }
        let arguments = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !arguments.is_empty() && !announced_now {
            out.extend(self.tool_delta_event(index, &item_id, &call_id, &name, arguments, is_custom));
        }
        out
    }

    /// 工具增量的一个事件帧（function 与 custom 的形态完全不同）。
    ///
    /// **custom 一律不发增量**，返回空。理由是内容形态对不上：上游按 JSON 分片
    /// 吐 `{"input": "…"}`，而 `custom_tool_call_input.delta` 的语义是**自由文本
    /// 本身的增量** —— 原样转发会让客户端把这些 JSON 外壳当成输入累积起来，最后
    /// 拿到的是一段带 `{"input":` 前缀的文本，工具照样执行不了。而增量是分片
    /// 到达的，中途无法可靠地剥出 JSON 外壳（可能停在转义序列中间）。
    ///
    /// 完整输入由收尾的 `custom_tool_call_input.done` 一次性交付（见
    /// `close_tools`），那一路拿到的是完整 `arguments`，可以正确解包。
    /// 客户端本来就必须处理 `.done`，少发增量不影响结果。
    fn tool_delta_event(
        &mut self,
        index: i64,
        item_id: &str,
        call_id: &str,
        name: &str,
        delta: &str,
        is_custom: bool,
    ) -> Vec<bytes::Bytes> {
        if is_custom {
            return Vec::new();
        }
        let data = tool_plan::restore_call(json!({
            "output_index": index,
            "item_id": item_id,
            "call_id": call_id,
            "name": name,
            "delta": delta,
        }), name, &self.plan);
        vec![self.event("response.function_call_arguments.delta", data)]
    }

    fn emit_created(&mut self) -> Vec<bytes::Bytes> {
        if self.created_sent {
            return Vec::new();
        }
        self.created_sent = true;
        let response = response_envelope(
            &self.response_id,
            &self.model,
            "in_progress",
            Vec::new(),
            Value::Null,
            &self.request,
            self.created,
            None,
        );
        vec![self.event("response.created", json!({ "response": response }))]
    }

    fn open_reasoning(&mut self) -> Vec<bytes::Bytes> {
        if self.reasoning_open {
            return Vec::new();
        }
        self.reasoning_open = true;
        self.reasoning_index = self.next_index;
        self.next_index += 1;
        self.reasoning_id = random_id("rs");
        vec![
            self.event(
                "response.output_item.added",
                json!({
                    "output_index": self.reasoning_index,
                    "item": {
                        "type": "reasoning",
                        "id": self.reasoning_id,
                        "status": "in_progress",
                        "summary": [],
                    },
                }),
            ),
            self.event(
                "response.reasoning_summary_part.added",
                json!({
                    "output_index": self.reasoning_index,
                    "item_id": self.reasoning_id,
                    "summary_index": 0,
                    "part": { "type": "summary_text", "text": "" },
                }),
            ),
        ]
    }

    fn close_reasoning(&mut self) -> Vec<bytes::Bytes> {
        if !self.reasoning_open || self.reasoning_closed {
            return Vec::new();
        }
        self.reasoning_closed = true;
        let item = json!({
            "type": "reasoning",
            "id": self.reasoning_id,
            "status": "completed",
            "summary": [{ "type": "summary_text", "text": self.reasoning }],
        });
        self.output_items.push((self.reasoning_index, item.clone()));
        vec![
            self.event(
                "response.reasoning_summary_text.done",
                json!({
                    "output_index": self.reasoning_index,
                    "item_id": self.reasoning_id,
                    "summary_index": 0,
                    "text": self.reasoning,
                }),
            ),
            self.event(
                "response.reasoning_summary_part.done",
                json!({
                    "output_index": self.reasoning_index,
                    "item_id": self.reasoning_id,
                    "summary_index": 0,
                    "part": { "type": "summary_text", "text": self.reasoning },
                }),
            ),
            self.event(
                "response.output_item.done",
                json!({ "output_index": self.reasoning_index, "item": item }),
            ),
        ]
    }

    fn open_text(&mut self) -> Vec<bytes::Bytes> {
        if self.text_open {
            return Vec::new();
        }
        self.text_open = true;
        self.text.clear();
        self.text_index = self.next_index;
        self.next_index += 1;
        self.text_id = random_id("msg");
        vec![
            self.event(
                "response.output_item.added",
                json!({
                    "output_index": self.text_index,
                    "item": {
                        "type": "message",
                        "id": self.text_id,
                        "status": "in_progress",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "", "annotations": [] }],
                    },
                }),
            ),
            self.event(
                "response.content_part.added",
                json!({
                    "output_index": self.text_index,
                    "item_id": self.text_id,
                    "content_index": 0,
                    "part": { "type": "output_text", "text": "", "annotations": [] },
                }),
            ),
        ]
    }

    fn push_text_delta(&mut self, delta: &str) -> Vec<bytes::Bytes> {
        self.text.push_str(delta);
        vec![self.event(
            "response.output_text.delta",
            json!({
                "output_index": self.text_index,
                "item_id": self.text_id,
                "content_index": 0,
                "delta": delta,
            }),
        )]
    }

    /// `phase` 为 `None` 时不补阶段标记（截断收尾走这条）。
    fn close_text(&mut self, phase: Option<&str>) -> Vec<bytes::Bytes> {
        if !self.text_open {
            return Vec::new();
        }
        self.text_open = false;
        let part = json!({
            "type": "output_text",
            "text": self.text,
            "annotations": [],
            "logprobs": [],
        });
        let mut item = json!({
            "type": "message",
            "id": self.text_id,
            "status": "completed",
            "role": "assistant",
            "content": [part.clone()],
        });
        if self.reasoning_collapse {
            responses_phase::apply(&mut item, phase);
        }
        self.output_items.push((self.text_index, item.clone()));
        vec![
            self.event(
                "response.output_text.done",
                json!({
                    "output_index": self.text_index,
                    "item_id": self.text_id,
                    "content_index": 0,
                    "text": self.text,
                }),
            ),
            self.event(
                "response.content_part.done",
                json!({
                    "output_index": self.text_index,
                    "item_id": self.text_id,
                    "content_index": 0,
                    "part": part,
                }),
            ),
            self.event(
                "response.output_item.done",
                json!({ "output_index": self.text_index, "item": item }),
            ),
        ]
    }

    fn close_tools(&mut self) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        // 按 output_index 顺序收尾（与宣告顺序一致）
        let mut keys: Vec<i64> = self.tools.keys().copied().collect();
        keys.sort_by_key(|key| self.tools.get(key).map(|tool| tool.index).unwrap_or(0));
        // 先把每个工具收成「待收尾的值」，再统一构造事件 —— 与 consume_tool
        // 同一理由：事件构造要动 `self.sequence`，不能与 `self.tools` 的借用重叠
        let mut finals: Vec<ToolFinal> = Vec::new();
        for key in keys {
            let Some(tool) = self.tools.get_mut(&key) else {
                continue;
            };
            let call_id = if tool.call_id.is_empty() { random_id("call") } else { tool.call_id.clone() };
            // 只拿到 index、没拿到名字的残片：不能宣告（宣告要 name），
            // 但也不能丢 —— 补一个占位名，否则客户端少一次工具调用
            let name = if tool.name.is_empty() { "unknown".to_string() } else { tool.name.clone() };
            let arguments = if tool.arguments.is_empty() { "{}".to_string() } else { tool.arguments.clone() };
            // 用统一口径构造 item：custom 命中时要输出 custom_tool_call 与
            // 裸文本 input，类型给错客户端就按 JSON 解析，工具照样跑不起来
            let item = {
                let mut value = tool_call_item(&name, &call_id, &arguments, &self.plan);
                // item_id 要沿用宣告时那个：客户端按它对上号
                if let Some(map) = value.as_object_mut() {
                    map.insert("id".to_string(), Value::String(tool.item_id.clone()));
                }
                value
            };
            self.output_items.push((tool.index, item.clone()));
            finals.push(ToolFinal {
                index: tool.index,
                item_id: tool.item_id.clone(),
                call_id,
                name,
                announced: tool.announced,
                item,
            });
        }
        // 事件构造与状态借用分开（同上）：这里已不再借 `self.tools`
        for final_ in finals {
            let is_custom = final_
                .item
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "custom_tool_call");
            if final_.announced {
                if is_custom {
                    // 自由文本工具按 `input` 收尾，且不带 call_id / name
                    let input = string_field(&final_.item, "input");
                    out.push(self.event(
                        "response.custom_tool_call_input.done",
                        json!({
                            "output_index": final_.index,
                            "item_id": final_.item_id,
                            "input": input,
                        }),
                    ));
                } else {
                    let arguments = string_field(&final_.item, "arguments");
                    out.push(response_event(
                        &mut self.sequence,
                        "response.function_call_arguments.done",
                        tool_plan::restore_call(json!({
                            "output_index": final_.index,
                            "item_id": final_.item_id,
                            "call_id": final_.call_id,
                            "name": final_.name,
                            "arguments": arguments,
                        }), &final_.name, &self.plan),
                    ));
                }
            }
            out.push(self.event(
                "response.output_item.done",
                json!({ "output_index": final_.index, "item": final_.item }),
            ));
        }
        out
    }
    /// 构造一个带 sequence_number 的事件帧。
    ///
    /// 内部转调自由函数 [`response_event`]：事件构造要动 `sequence`，
    /// 而调用点常常正借着 `self.tools` —— 写成 `&mut self` 方法会撞借用检查，
    /// 所以真正的实现在自由函数里，调用点传 `&mut self.sequence` 即可。
    fn event(&mut self, event: &str, data: Value) -> bytes::Bytes {
        response_event(&mut self.sequence, event, data)
    }
}

/// 构造一个带 `sequence_number` 的 Responses 事件帧。
///
/// Responses 协议要求每个事件带**单调递增**的序号，客户端（官方 SDK）
/// 会用它检测事件乱序与丢帧。序号由调用方持有的计数器提供。
pub fn response_event(sequence: &mut i64, event: &str, mut data: Value) -> bytes::Bytes {
    let current = *sequence;
    *sequence += 1;
    if let Some(map) = data.as_object_mut() {
        map.insert("type".to_string(), Value::String(event.to_string()));
        map.insert("sequence_number".to_string(), Value::from(current));
    }
    event_frame(event, &data)
}

/// 上游走了聚合路径（`ForwardOutcome::Completion`）但下游要流式时，
/// 把聚合出来的 response 对象补成完整的流式事件序列。
///
/// ── 为什么需要它 ────────────────────────────────────────────
/// 部分有状态适配器（如 CatPaw）直接回 `Completion` 而不给流。此时若按
/// 「下游的 stream 标志」硬回 `application/json`，WS 入口（恒为流式）会拿到
/// 一个 200 的 JSON 而不是 SSE，只能把它当成失败 —— 整轮历史也因此提交不了。
///
/// ── 为什么要逐项补 `output_item.done` ─────────────────────────
/// 终态事件不够：Codex 的 `ResponseCompleted` 只解析 `id` / `usage` /
/// `usage_metadata`（见 openai/codex 的 `sse/responses.rs`），输出项是靠
/// `response.output_item.done` 收集的。只发终态的话，客户端拿到的是一轮
/// 「成功但没有任何输出」的响应。
pub fn completion_events(response: &Value) -> Vec<bytes::Bytes> {
    let mut sequence = 0;
    let mut frames = Vec::new();
    let mut in_progress = response.clone();
    if let Some(map) = in_progress.as_object_mut() {
        map.insert("status".to_string(), Value::String("in_progress".to_string()));
        map.insert("output".to_string(), Value::Array(Vec::new()));
        map.insert("completed_at".to_string(), Value::Null);
        map.insert("error".to_string(), Value::Null);
    }
    frames.push(response_event(
        &mut sequence,
        "response.created",
        json!({ "response": in_progress }),
    ));
    let status = response.get("status").and_then(Value::as_str);
    let terminal = match status {
        Some("incomplete") => "response.incomplete",
        Some("failed") => "response.failed",
        _ => "response.completed",
    };
    if status == Some("failed") {
        // 失败回合绝不下发已完成输出项（特别是工具调用），避免客户端在
        // `response.failed` 之前误执行失败回合的工具；有结构化 error 时
        // 同步补发一条 error 事件，与 `ResponsesStream::finish` 对齐。
        if let Some(error) = response.get("error").filter(|value| value.is_object()) {
            let code = error.get("code").cloned().unwrap_or(Value::Null);
            let message = string_field(error, "message");
            let message = if message.is_empty() {
                "上游返回失败状态".to_string()
            } else {
                message
            };
            frames.push(response_event(
                &mut sequence,
                "error",
                json!({ "code": code, "message": message, "param": Value::Null }),
            ));
        }
    } else if let Some(items) = response.get("output").and_then(Value::as_array) {
        // 按 Responses 流式协议为每一项补齐 added / delta / done：
        // 既满足按 output_item.done 收集项的 Codex，也满足按 output_text.delta
        // 渲染正文的官方 SDK 与第三方流式客户端。
        for (index, item) in items.iter().enumerate() {
            push_completion_item_events(&mut frames, &mut sequence, index as i64, item);
        }
    }
    frames.push(response_event(
        &mut sequence,
        terminal,
        json!({ "response": response.clone() }),
    ));
    frames
}

/// 将单个聚合输出项展开为标准的 `added → delta → done` 流式事件序列。
fn push_completion_item_events(
    frames: &mut Vec<bytes::Bytes>,
    sequence: &mut i64,
    output_index: i64,
    item: &Value,
) {
    let kind = string_field(item, "type");
    match kind.as_str() {
        "message" => {
            let item_id = {
                let raw = string_field(item, "id");
                if raw.is_empty() { random_id("msg") } else { raw }
            };
            let role = {
                let raw = string_field(item, "role");
                if raw.is_empty() { "assistant".to_string() } else { raw }
            };
            frames.push(response_event(
                sequence,
                "response.output_item.added",
                json!({
                    "output_index": output_index,
                    "item": {
                        "type": "message",
                        "id": item_id,
                        "status": "in_progress",
                        "role": role,
                        "content": [],
                    },
                }),
            ));
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for (content_index, part) in parts.iter().enumerate() {
                    if string_field(part, "type") != "output_text" {
                        continue;
                    }
                    let text = string_field(part, "text");
                    frames.push(response_event(
                        sequence,
                        "response.content_part.added",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "content_index": content_index as i64,
                            "part": { "type": "output_text", "text": "", "annotations": [] },
                        }),
                    ));
                    if !text.is_empty() {
                        frames.push(response_event(
                            sequence,
                            "response.output_text.delta",
                            json!({
                                "output_index": output_index,
                                "item_id": item_id,
                                "content_index": content_index as i64,
                                "delta": text,
                            }),
                        ));
                    }
                    frames.push(response_event(
                        sequence,
                        "response.output_text.done",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "content_index": content_index as i64,
                            "text": text,
                        }),
                    ));
                    frames.push(response_event(
                        sequence,
                        "response.content_part.done",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "content_index": content_index as i64,
                            "part": part.clone(),
                        }),
                    ));
                }
            }
            frames.push(response_event(
                sequence,
                "response.output_item.done",
                json!({ "output_index": output_index, "item": item.clone() }),
            ));
        }
        "reasoning" => {
            let item_id = {
                let raw = string_field(item, "id");
                if raw.is_empty() { random_id("rs") } else { raw }
            };
            frames.push(response_event(
                sequence,
                "response.output_item.added",
                json!({
                    "output_index": output_index,
                    "item": {
                        "type": "reasoning",
                        "id": item_id,
                        "status": "in_progress",
                        "summary": [],
                    },
                }),
            ));
            if let Some(parts) = item.get("summary").and_then(Value::as_array) {
                for (summary_index, part) in parts.iter().enumerate() {
                    let text = string_field(part, "text");
                    frames.push(response_event(
                        sequence,
                        "response.reasoning_summary_part.added",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "summary_index": summary_index as i64,
                            "part": { "type": "summary_text", "text": "" },
                        }),
                    ));
                    if !text.is_empty() {
                        frames.push(response_event(
                            sequence,
                            "response.reasoning_summary_text.delta",
                            json!({
                                "output_index": output_index,
                                "item_id": item_id,
                                "summary_index": summary_index as i64,
                                "delta": text,
                            }),
                        ));
                    }
                    frames.push(response_event(
                        sequence,
                        "response.reasoning_summary_text.done",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "summary_index": summary_index as i64,
                            "text": text,
                        }),
                    ));
                    frames.push(response_event(
                        sequence,
                        "response.reasoning_summary_part.done",
                        json!({
                            "output_index": output_index,
                            "item_id": item_id,
                            "summary_index": summary_index as i64,
                            "part": part.clone(),
                        }),
                    ));
                }
            }
            frames.push(response_event(
                sequence,
                "response.output_item.done",
                json!({ "output_index": output_index, "item": item.clone() }),
            ));
        }
        "function_call" => {
            let item_id = {
                let raw = string_field(item, "id");
                if raw.is_empty() { random_id("fc") } else { raw }
            };
            let call_id = string_field(item, "call_id");
            let name = string_field(item, "name");
            let arguments = string_field(item, "arguments");
            let mut added_item = item.clone();
            if let Some(map) = added_item.as_object_mut() {
                map.insert("id".to_string(), Value::String(item_id.clone()));
                map.insert("status".to_string(), Value::String("in_progress".to_string()));
                map.insert("arguments".to_string(), Value::String(String::new()));
            }
            frames.push(response_event(
                sequence,
                "response.output_item.added",
                json!({ "output_index": output_index, "item": added_item }),
            ));
            let namespace = item.get("namespace").cloned();
            if !arguments.is_empty() {
                let mut delta = json!({
                    "output_index": output_index,
                    "item_id": item_id,
                    "call_id": call_id,
                    "name": name,
                    "delta": arguments,
                });
                if let (Some(ns), Some(map)) = (namespace.clone(), delta.as_object_mut()) {
                    map.insert("namespace".to_string(), ns);
                }
                frames.push(response_event(
                    sequence,
                    "response.function_call_arguments.delta",
                    delta,
                ));
            }
            let mut done = json!({
                "output_index": output_index,
                "item_id": item_id,
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
            });
            if let (Some(ns), Some(map)) = (namespace, done.as_object_mut()) {
                map.insert("namespace".to_string(), ns);
            }
            frames.push(response_event(
                sequence,
                "response.function_call_arguments.done",
                done,
            ));
            frames.push(response_event(
                sequence,
                "response.output_item.done",
                json!({ "output_index": output_index, "item": item.clone() }),
            ));
        }
        "custom_tool_call" => {
            let item_id = {
                let raw = string_field(item, "id");
                if raw.is_empty() { random_id("ctc") } else { raw }
            };
            let input = string_field(item, "input");
            let mut added_item = item.clone();
            if let Some(map) = added_item.as_object_mut() {
                map.insert("id".to_string(), Value::String(item_id.clone()));
                map.insert("status".to_string(), Value::String("in_progress".to_string()));
                map.insert("input".to_string(), Value::String(String::new()));
            }
            frames.push(response_event(
                sequence,
                "response.output_item.added",
                json!({ "output_index": output_index, "item": added_item }),
            ));
            frames.push(response_event(
                sequence,
                "response.custom_tool_call_input.done",
                json!({ "output_index": output_index, "item_id": item_id, "input": input }),
            ));
            frames.push(response_event(
                sequence,
                "response.output_item.done",
                json!({ "output_index": output_index, "item": item.clone() }),
            ));
        }
        _ => {
            frames.push(response_event(
                sequence,
                "response.output_item.done",
                json!({ "output_index": output_index, "item": item.clone() }),
            ));
        }
    }
}

/// 非流式聚合：把 Chat SSE 字节流收成一个 Responses 响应对象。
///
/// 非流式 Responses 请求也要上游走流式（各家上游的流式才是完整能力），
/// 收完后聚合成 JSON 返回 —— 与 `/v1/chat/completions` 的非流式路径同一思路。
pub struct ResponsesCollector {
    buffer: SseLineBuffer,
    text: String,
    reasoning: String,
    tools: std::collections::BTreeMap<i64, ToolAccum>,
    usage: Option<Value>,
    finish_reason: Option<String>,
    saw_done: bool,
    phase_eligible: bool,
    id: String,
    created: i64,
}

impl ResponsesCollector {
    pub fn new() -> Self {
        Self {
            buffer: SseLineBuffer::new(),
            text: String::new(),
            reasoning: String::new(),
            tools: std::collections::BTreeMap::new(),
            usage: None,
            finish_reason: None,
            saw_done: false,
            phase_eligible: true,
            id: String::new(),
            created: logging::now_ms() / 1000,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        for payload in self.buffer.push(chunk) {
            self.consume_payload(payload);
        }
    }

    pub fn finish(&mut self) {
        for payload in self.buffer.finish() {
            self.consume_payload(payload);
        }
    }

    fn consume_payload(&mut self, payload: Option<String>) {
        match payload {
            None => self.saw_done = true,
            Some(data) => match serde_json::from_str::<Value>(&data) {
                Ok(value) => self.consume(&value),
                Err(_) => self.phase_eligible = false,
            },
        }
    }

    fn consume(&mut self, chunk: &Value) {
        self.phase_eligible &= responses_phase::response_is_successful(chunk);
        if let Some(id) = chunk.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            if self.id.is_empty() {
                self.id = id.to_string();
            }
        }
        if let Some(created) = chunk.get("created").and_then(Value::as_i64) {
            self.created = created;
        }
        if let Some(usage) = chunk.get("usage").filter(|value| value.is_object()) {
            super::usage::merge_chat(&mut self.usage, usage);
        }
        let choice = chunk.pointer("/choices/0");
        if let Some(finish) = choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            self.finish_reason = Some(finish.to_string());
        }
        let Some(delta) = choice.and_then(|choice| choice.get("delta")) else {
            return;
        };
        let reasoning = {
            let from_field = string_field(delta, "reasoning_content");
            if from_field.is_empty() { string_field(delta, "reasoning") } else { from_field }
        };
        self.reasoning.push_str(&reasoning);
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            self.text.push_str(text);
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let key = call.get("index").and_then(Value::as_i64).unwrap_or(0);
                let entry = self.tools.entry(key).or_default();
                if let Some(id) = call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    entry.call_id = id.to_string();
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        entry.name = name.to_string();
                    }
                }
                if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    entry.arguments.push_str(arguments);
                }
            }
        }
    }

    /// 收成一个 Responses 响应对象
    pub fn into_response(self, model: &str, request: &Value, reasoning_collapse: bool) -> Value {
        let plan = tool_plan::plan_tools(request);
        let mut output: Vec<Value> = Vec::new();
        if !self.reasoning.is_empty() {
            output.push(json!({
                "type": "reasoning",
                "id": random_id("rs"),
                "summary": [{ "type": "summary_text", "text": self.reasoning }],
            }));
        }
        let incomplete = responses_phase::incomplete_reason(self.finish_reason.as_deref());
        if !self.text.is_empty() || self.tools.is_empty() {
            let mut item = json!({
                "type": "message",
                "id": random_id("msg"),
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": self.text, "annotations": [], "logprobs": [] }],
            });
            if reasoning_collapse {
                responses_phase::apply(&mut item, responses_phase::message_phase(
                    self.finish_reason.as_deref(), !self.tools.is_empty(), self.saw_done && self.phase_eligible,
                ));
            }
            output.push(item);
        }
        for (_, tool) in self.tools {
            let name = if tool.name.is_empty() { "unknown".to_string() } else { tool.name };
            let call_id = if tool.call_id.is_empty() { random_id("call") } else { tool.call_id };
            let arguments = if tool.arguments.is_empty() { "{}".to_string() } else { tool.arguments };
            // 与另外两个回程出口共用口径：custom 命中时输出 custom_tool_call
            // （item id 的前缀由 tool_call_item 内部按类型选，不必在这里管）
            output.push(tool_call_item(&name, &call_id, &arguments, &plan));
        }
        let status = if incomplete.is_some() { "incomplete" } else { "completed" };
        let id = if self.id.is_empty() { random_id("resp") } else { self.id.clone() };
        let mut body = response_envelope(
            &id,
            model,
            status,
            output,
            usage_to_responses(self.usage.as_ref()),
            request,
            self.created,
            incomplete,
        );
        if let Some(map) = body.as_object_mut() {
            map.insert("output_text".to_string(), Value::String(self.text));
        }
        body
    }
}

impl Default for ResponsesCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    //! 「第三方模型回答完自动折叠过程」的阶段标记判据。
    //!
    //! Codex 桌面端只在最后一条助手消息带 `phase: "final_answer"` 时才折叠
    //! 这一轮的过程，所以这三条钉住的是**何时补 `commentary`、何时补
    //! `final_answer`、关掉时一个字都不补**。

    use super::*;

    /// 从 SSE 字节里取出所有助手消息 `response.output_item.done` 的 phase。
    fn message_phases(chunks: &[bytes::Bytes]) -> Vec<Option<String>> {
        let text: String = chunks
            .iter()
            .map(|chunk| String::from_utf8_lossy(chunk).to_string())
            .collect();
        text.split("\n\n")
            .filter_map(|event| event.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .filter(|data| {
                data.get("type").and_then(Value::as_str) == Some("response.output_item.done")
                    && data.pointer("/item/type").and_then(Value::as_str) == Some("message")
            })
            .map(|data| {
                data.pointer("/item/phase")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    }

    /// 一段只含正文的 chat SSE（无工具调用）。
    fn text_only_stream() -> Vec<u8> {
        b"data: {\"id\":\"chatcmpl_a\",\"created\":1,\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"\xe7\xad\x94\xe6\xa1\x88\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_vec()
    }

    /// 一段正文在前、工具调用收尾的 chat SSE。
    fn text_then_tool_stream() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            b"data: {\"id\":\"chatcmpl_b\",\"created\":1,\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"\xe5\x85\x88\xe7\x9c\x8b\xe7\x9c\x8b\"}}]}\n\n",
        );
        out.extend_from_slice(
            b"data: {\"id\":\"chatcmpl_b\",\"created\":1,\"model\":\"m\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"shell\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        out.extend_from_slice(b"data: [DONE]\n\n");
        out
    }

    /// 无工具调用的整段回复：最后一条正文补 `final_answer`。
    #[test]
    fn text_without_tool_calls_is_final_answer() {
        let mut machine = ResponsesStream::new("m", &json!({}), true);
        let chunks = machine.push(&text_only_stream());
        let phases = message_phases(&chunks);
        assert_eq!(phases, vec![Some("final_answer".to_string())]);
        // `response.completed` 里回显的 output 也要带同一份阶段标记：
        // 客户端读完整对象时不能只看到事件里有、终态里没有
        let text: String = chunks
            .iter()
            .map(|chunk| String::from_utf8_lossy(chunk).to_string())
            .collect();
        let completed = text
            .split("\n\n")
            .filter_map(|event| event.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .find(|data| data.get("type").and_then(Value::as_str) == Some("response.completed"))
            .expect("应当有 response.completed");
        assert_eq!(
            completed.pointer("/response/output/0/phase"),
            Some(&json!("final_answer"))
        );
    }

    /// 工具调用前的正文只是过程说明，补 `commentary`。
    #[test]
    fn text_before_tool_calls_is_commentary() {
        let mut machine = ResponsesStream::new("m", &json!({}), true);
        let phases = message_phases(&machine.push(&text_then_tool_stream()));
        assert_eq!(phases, vec![Some("commentary".to_string())]);
    }

    /// 开关关闭时原样重建：一个 phase 都不补。
    #[test]
    fn phase_is_absent_unless_enabled() {
        let mut machine = ResponsesStream::new("m", &json!({}), false);
        let phases = message_phases(&machine.push(&text_only_stream()));
        assert_eq!(phases, vec![None]);
    }

    /// 被截断的响应（输出预算用尽 / 内容过滤）不算真正回答完，不补阶段标记 ——
    /// 与 Codex++ 对 `response.incomplete` 的处置一致，否则半截答案会被折叠成收尾。
    #[test]
    fn truncated_response_gets_no_phase() {
        let mut machine = ResponsesStream::new("m", &json!({}), true);
        let truncated = b"data: {\"id\":\"chatcmpl_c\",\"created\":1,\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"\xe5\x8d\x8a\xe6\x88\xaa\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n".to_vec();
        assert_eq!(message_phases(&machine.push(&truncated)), vec![None]);
    }

    /// 非流式聚合与流式同一判据。
    #[test]
    fn collector_marks_message_phase_by_tool_calls() {
        let final_answer = responses_from_chat(
            &json!({
                "id": "chatcmpl_a",
                "choices": [{ "message": { "role": "assistant", "content": "答案" }, "finish_reason": "stop" }]
            }),
            "m",
            &json!({}),
            true,
        );
        assert_eq!(final_answer["output"][0]["phase"], "final_answer");

        let commentary = responses_from_chat(
            &json!({
                "id": "chatcmpl_b",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "先看看",
                        "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "shell", "arguments": "{}" } }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }),
            "m",
            &json!({}),
            true,
        );
        assert_eq!(commentary["output"][0]["phase"], "commentary");
    }

    /// 聚合体补成流式事件时，序号连续、created 为空 output、正文具备完整
    /// added/delta/done 生命周期、终态带完整内容。
    #[test]
    fn completion_events_form_a_valid_stream() {
        let response = json!({
            "id": "resp_done",
            "object": "response",
            "status": "completed",
            "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "完成" }] }],
        });
        let frames = completion_events(&response);

        let mut buffer = SseLineBuffer::new();
        let mut payloads = Vec::new();
        for frame in &frames {
            payloads.extend(buffer.push(frame));
        }
        let events: Vec<Value> = payloads
            .into_iter()
            .flatten()
            .filter_map(|data| serde_json::from_str(&data).ok())
            .collect();

        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "response.created",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event["sequence_number"], index as i64);
        }
        assert_eq!(events[0]["response"]["status"], "in_progress");
        assert_eq!(events[0]["response"]["output"].as_array().map(Vec::len), Some(0));
        assert_eq!(events[3]["delta"], "完成");
        assert_eq!(events[6]["output_index"], 0);
        assert_eq!(events[6]["item"]["type"], "message");
        assert_eq!(events[7]["response"]["id"], "resp_done");
        assert_eq!(events[7]["response"]["output"].as_array().map(Vec::len), Some(1));
    }

    /// 非正常收尾的聚合体用对应的终态事件名，不冒充 completed；
    /// 失败聚合体即使携带残留工具项，也绝不在 `response.failed` 前下发已完成项。
    #[test]
    fn completion_events_use_matching_terminal_event() {
        let incomplete = json!({ "id": "resp_i", "status": "incomplete", "output": [] });
        let failed = json!({
            "id": "resp_f",
            "status": "failed",
            "error": { "code": "upstream_network_error", "message": "上游断流" },
            "output": [{
                "type": "function_call",
                "id": "fc_1",
                "status": "completed",
                "call_id": "call_1",
                "name": "shell",
                "arguments": "{}"
            }],
        });
        let collect = |response: &Value| -> Vec<Value> {
            let frames = completion_events(response);
            let mut buffer = SseLineBuffer::new();
            let mut out = Vec::new();
            for frame in &frames {
                for data in buffer.push(frame).into_iter().flatten() {
                    if let Ok(value) = serde_json::from_str::<Value>(&data) {
                        out.push(value);
                    }
                }
            }
            out
        };
        let incomplete_events = collect(&incomplete);
        assert_eq!(incomplete_events.last().unwrap()["type"], "response.incomplete");

        let failed_events = collect(&failed);
        let failed_kinds: Vec<&str> = failed_events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();
        assert_eq!(failed_kinds, vec!["response.created", "error", "response.failed"]);
        assert_eq!(failed_events[1]["code"], "upstream_network_error");
    }

    /// `finish_reason` 里的失败信号要落到 `status: failed` 与 `error`，
    /// 且清空 `output`（即便附带工具调用也不能成为已完成可执行项），与流式一致。
    #[test]
    fn completion_with_network_error_is_failed() {
        let response = responses_from_chat(
            &json!({
                "id": "chatcmpl_x",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": { "name": "shell", "arguments": "{}" }
                        }]
                    },
                    "finish_reason": "network_error"
                }]
            }),
            "m",
            &json!({}),
            false,
        );
        assert_eq!(response["status"], "failed");
        assert_eq!(response["output"].as_array().map(Vec::len), Some(0));
        assert_eq!(response["error"]["code"], "upstream_network_error");
        assert!(response["error"]["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
    }

    /// 正常的 `stop` 不受失败判定影响。
    #[test]
    fn completion_with_stop_is_completed() {
        let response = responses_from_chat(
            &json!({
                "id": "chatcmpl_y",
                "choices": [{
                    "message": { "role": "assistant", "content": "好" },
                    "finish_reason": "stop"
                }]
            }),
            "m",
            &json!({}),
            false,
        );
        assert_eq!(response["status"], "completed");
        assert_eq!(response["error"], Value::Null);
    }

    #[test]
    fn encrypted_content_content_block_is_removed() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "hello" },
                    { "type": "encrypted_content", "encrypted_content": "opaque" }
                ]
            }]
        }))
        .expect("conversion should succeed");

        let message = &chat["messages"][0];
        assert_eq!(message["role"], "user");
        assert_eq!(message["content"], "hello");
    }

    #[test]
    fn encrypted_content_only_message_is_dropped() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [{
                    "type": "encrypted_content",
                    "encrypted_content": "opaque"
                }]
            }]
        }))
        .expect("conversion should succeed");

        assert!(chat["messages"].as_array().is_some_and(Vec::is_empty));
    }

    #[test]
    fn encrypted_content_is_removed_but_images_remain() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "encrypted_content", "encrypted_content": "opaque" },
                    { "type": "input_image", "image_url": "https://example.com/a.png" }
                ]
            }]
        }))
        .expect("conversion should succeed");

        let content = &chat["messages"][0]["content"];
        assert_eq!(content.as_array().map(Vec::len), Some(1));
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(content[0]["image_url"]["url"], "https://example.com/a.png");
    }

    #[test]
    fn reasoning_encrypted_content_remains_supported() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [{ "type": "summary_text", "text": "thinking" }],
                    "encrypted_content": "opaque-reasoning"
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "answer" }]
                }
            ]
        }))
        .expect("conversion should succeed");

        let assistant = &chat["messages"][0];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["reasoning_content"], "thinking");
        assert_eq!(assistant["_wb_encrypted_content"], "opaque-reasoning");
    }

    #[test]
    fn empty_tool_result_is_preserved() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call-1",
                    "name": "lookup",
                    "arguments": "{}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call-1",
                    "output": ""
                }
            ]
        }))
        .expect("conversion should succeed");

        let messages = chat["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["tool_call_id"], "call-1");
    }

    #[test]
    fn agent_message_keeps_plaintext_and_drops_encrypted_block() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [{
                "type": "agent_message",
                "content": [
                    { "type": "input_text", "text": "delegate this task" },
                    { "type": "encrypted_content", "encrypted_content": "opaque" }
                ]
            }]
        }))
        .expect("conversion should succeed");

        let messages = chat["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "delegate this task");
    }

    #[test]
    fn encrypted_only_agent_message_is_not_emitted_as_empty_user() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [
                {
                    "type": "agent_message",
                    "content": [{ "type": "encrypted_content", "encrypted_content": "opaque" }]
                },
                {
                    "type": "agent_message",
                    "encrypted_content": "opaque-top-level"
                }
            ]
        }))
        .expect("conversion should succeed");

        assert!(chat["messages"].as_array().is_some_and(Vec::is_empty));
    }

    #[test]
    fn agent_message_preserves_images_and_alternate_shapes() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [
                {
                    "type": "agent_message",
                    "message": "from child agent"
                },
                {
                    "type": "agent_message",
                    "content": { "type": "input_text", "text": "single block" }
                },
                {
                    "type": "agent_message",
                    "content": [
                        { "type": "encrypted_content", "encrypted_content": "opaque" },
                        { "type": "input_image", "image_url": "https://example.com/agent.png" }
                    ]
                }
            ]
        }))
        .expect("conversion should succeed");

        let messages = chat["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "from child agent");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "single block");
        assert_eq!(messages[2]["role"], "user");
        let content = &messages[2]["content"];
        assert_eq!(content.as_array().map(Vec::len), Some(1));
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(content[0]["image_url"]["url"], "https://example.com/agent.png");
    }

    #[test]
    fn encrypted_only_agent_message_does_not_clear_pending_reasoning() {
        let chat = chat_from_responses(&json!({
            "model": "m",
            "input": [
                {
                    "type": "reasoning",
                    "summary": [{ "type": "summary_text", "text": "thinking" }],
                    "encrypted_content": "opaque-reasoning"
                },
                {
                    "type": "agent_message",
                    "content": [{ "type": "encrypted_content", "encrypted_content": "opaque" }]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "answer" }]
                }
            ]
        }))
        .expect("conversion should succeed");

        let messages = chat["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[0]["reasoning_content"], "thinking");
        assert_eq!(messages[0]["_wb_encrypted_content"], "opaque-reasoning");
    }

    #[test]
    fn reasoning_effort_is_trimmed_and_lowercased() {
        for (input, expected) in [("MAX", "max"), (" High ", "high")] {
            let chat = chat_from_responses(&json!({
                "model": "m",
                "input": "hello",
                "reasoning": { "effort": input }
            }))
            .expect("conversion should succeed");
            assert_eq!(chat["reasoning_effort"], json!(expected));
        }
    }
}
