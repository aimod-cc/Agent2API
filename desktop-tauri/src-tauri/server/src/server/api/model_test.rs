//! 模型测试 API（模型管理页操作列那颗「测试」）：
//!
//!   POST /api/models/test   `{provider, model, account_id?, prompt?, system_prompt?,
//!                            reasoning?, stream?, protocol?, proxy?, timeout_secs?, test_id?}`
//!                            → 一次真实请求的结果
//!
//! ── 为什么单独开一个模块 ─────────────────────────────────────
//! 它与 `model_manage.rs`（纯读写模型规则，不碰转发）和 `chat.rs`（对外网关面）
//! 都不同：它挂在管理面（要管理员会话 / 网关 Key）、却要**真打上游**，而且
//! 走的就是生产那条转发链路。放在一起会让「这一条到底算不算对外契约」得翻
//! 代码才知道；独立文件 + 独立登记（与 `models.rs` / `auto_checkin.rs` 同一分工）
//! 让分组在路由表上直接可见。
//!
//! ── 关键取舍：测试走**真实转发链路**，不自己拼一条 ─────────────
//! `UpstreamService::forward` 是唯一出口 —— token 刷新、429 换号与限额记账、
//! 出站指纹脱敏、系统提示词模式、协议翻译、思考等级注入、调试报文与请求日志
//! 全都在那条链路上。自己实现一条「内部转发」看着更简单，代价是结论与生产
//! 表现**迟早分叉**（参考项目 OmniProxy 在 `modelTestRun.ts` 里也走过这一步：
//! 它后来改成「按被测目标的原生协议打本机真实网关」）。
//!
//! ── 与生产请求的不同（靠 `ForwardRequest` 的收窄字段实现）──────
//!   1. **钉住这一家**：`allowed_providers = KeyScope::provider_only(provider)`
//!      —— 同一个对外名允许在多家各挂一条映射，不定家的话「测这一行」测出来的
//!      是别人，结论无法归因；
//!   2. **钉住这一个账号**：`pinned_account`（见 `core::upstream::rotate`），
//!      而且**不顺延** —— 问的是「这个账号行不行」，换个人跑通只会把结论搅浑；
//!   3. **不去重**：`dedupe_key` 传空串。去重是「相同 body 的快速重试排队」，
//!      而测试常常就要并发地对多个账号各发一次同样的 body（前端一个账号一条
//!      请求），去重会让它们互相等待、甚至只跑一条。
//!   4. **跳过模型的启停门禁**：`ignore_model_gate`。这颗按钮的用法是「先测通、
//!      再决定要不要启用」，被测的行往往就是关着的；生产链路上「承载家全被
//!      关闭」的模型以 404 拒之门外，那道门会把被测对象挡在门外。候选直接取
//!      第 1 条钉住的那家，发送侧按家改写照常走生产语义（关闭的绑定解析不出
//!      目标 → 名字原样直发、映射上的思考等级不注入）—— 测的正是「这个模型
//!      在这家上游的真实形态」，不是「开了开关之后大概会怎样」。
//!   5. **支持按次临时切换出网节点**：`proxy_override`。缺省跟随账号自身绑定的
//!      代理配置，也可在测试弹窗里临时指定「直连」或代理池中的任意节点，仅对本次
//!      测试请求生效、不改动账号落盘的代理设置。
//!   6. **支持网关对话协议三选一**：`protocol`（`chat_completions` / `responses` /
//!      `anthropic`）。按所选协议组装下游请求、经过 `core::protocol` 转换成内部
//!      Chat 形态送入转发层，收到上游回复后再按所选协议做回程转换与字段提取，
//!      一并验证协议转换链路是否畅通。
//!
//! 除这几处外，其它一切都与真实请求一致 —— 包括**会消耗额度**。
//!
//! ── 记账：进请求日志，但被报表排除 ────────────────────────────
//! 测试请求走的是同一条链路，所以它会像真实请求一样被记下来（`is_test = 1`）。
//! 请求日志照常显示（能对照、能翻查），报表聚合把它排除（人工反复发起的样本
//! 混进趋势图会把真实流量读歪）。进行中行也一样：先 `record_started`，
//! 收尾 `record_entry` 补全终态。
//!
//! ── 客户端断线 ──────────────────────────────────────────────
//! 与 `/v1/*` 同一套：`cancellation::register` 让这条测试可以被「终止请求」
//! 终止，`DisconnectGuard` 在 handler 被 axum 取消时补一条 408 终态
//! （否则那条进行中行会一直挂在请求日志里）。前端「中止测试」= 关掉这一层
//! 弹窗 = abort 掉 fetch，落到的就是这个守卫。
//!
//! ── 状态码口径：结果失败也是 2xx ─────────────────────────────
//! 「这次测试跑完了，结论是失败」与「这条管理请求本身没法处理」是两件事：
//! 上游错误、账号不可用、所选节点不可用这些结论都放在响应体的 `status` / `error` 里，
//! HTTP 一律 200（与 `/api/models/refresh` 永远 2xx 同一取舍），前端因此能拿到
//! 结构化的结论，而不是先去解析错误响应。真正非 2xx 的只有「请求本身不合法」
//! （缺 provider / model，或这个模型不在该家的清单里）。

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::key_scope::KeyScope;
use crate::server::core::protocol::{anthropic, gemini, responses};
use crate::server::core::upstream::ProxyOverride;
use crate::server::core::providers::{catalog, images as image_models};
use crate::server::core::upstream::aggregate::{
    aggregate_frame_stream_with_delta, StreamDeltaEvent,
};
use crate::server::core::upstream::cancellation::{self, CancelToken};
use crate::server::core::upstream::sse::FramePolicy;
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardRequest};
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::request_stats::RequestSource;
use crate::server::ServerState;

use super::disconnect_guard::DisconnectGuard;
use super::{model_test_images, pipeline};

/// 用户提示词留空时的默认值（前端展示同一份文案）。
///
/// 取「你好」而不是一句有信息量的话：测试要的是**最小请求** —— 越短越省额度、
/// 越少触发上游的内容策略，也越容易看出「通不通」这件事本身。
pub const DEFAULT_TEST_PROMPT: &str = "你好";
/// 提示词长度上限（用户提示词与系统提示词各一）。
///
/// 与 OmniProxy 的 `MAX_TEST_PROMPT_LENGTH` 同值：测试不是聊天，一段超长提示词
/// 既没有意义（结论还是「通不通」），又可能把上游的限额 / 风控额度一次烧掉。
const MAX_PROMPT_CHARS: usize = 4000;
/// 单次测试的默认总预算（含等上游首帧与聚合完整段回答），对话、指纹探针与图片模型统一为 360 秒。
///
/// 为什么测试要有自己的上界（而生产请求没有）：生产请求的等待由客户端自己决定
/// （它随时能断开），而测试是**弹窗里的一次等待** —— 没有上界时，一个上游卡住
/// 的账号会让弹窗一直转圈，用户既不知道该等多久、也不知道能不能关。
///
/// 桌面壳（`src/gateway.rs`）与远端传输层（`src/remote/transport.rs`）会按本次请求的
/// `timeout_secs` 额外留出 15 秒缓冲，确保后端先返回清晰的「测试超时」而不是传输层报错。
const DEFAULT_TEST_TIMEOUT_SECS: u64 = 360;
/// 语音合成测试的默认提示词（一段短句，够验证「连得通、拿得到音频」）。
const DEFAULT_TEST_TTS_PROMPT: &str = "你好，这是一次语音合成连通性测试。";
const MIN_TEST_TIMEOUT_SECS: u64 = 10;
const MAX_TEST_TIMEOUT_SECS: u64 = 600;
const TEST_TIMEOUT: Duration = Duration::from_secs(DEFAULT_TEST_TIMEOUT_SECS);

/// 模型测试协议（对话四选一 + 图片生成/编辑 + 嵌入 Embeddings + 重排 Rerank + 决策 Decisions / System One）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestProtocol {
    ChatCompletions,
    Responses,
    Anthropic,
    Gemini,
    ImagesGenerations,
    ImagesEdits,
    Embeddings,
    Rerank,
    Decisions,
    SystemOne,
    Tts,
    Transcription,
}

impl TestProtocol {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "chat" | "chat_completions" => Ok(Self::ChatCompletions),
            "responses" => Ok(Self::Responses),
            "anthropic" | "messages" => Ok(Self::Anthropic),
            "gemini" | "google" | "google_gemini" => Ok(Self::Gemini),
            "images" | "image" | "images_generations" | "image_generations" | "openai_images" => {
                Ok(Self::ImagesGenerations)
            }
            "images_edits" | "image_edits" | "images_edit" | "image_edit" | "edit" => {
                Ok(Self::ImagesEdits)
            }
            "embeddings" | "embedding" | "openai_embeddings" => Ok(Self::Embeddings),
            "rerank" | "reranks" | "cohere_rerank" => Ok(Self::Rerank),
            "decisions" | "decision" | "openai_decisions" => Ok(Self::Decisions),
            "systemone" | "system_one" | "system-one" => Ok(Self::SystemOne),
            "tts" | "speech" | "audio_speech" | "audio/speech" | "gemini_tts" => Ok(Self::Tts),
            "transcription" | "transcriptions" | "asr" | "stt" | "audio_transcription"
            | "audio_transcriptions" | "audio/transcriptions" => Ok(Self::Transcription),
            other => Err(format!(
                "不支持的测试协议 {other}（可选 chat_completions / responses / anthropic / gemini / images_generations / images_edits / embeddings / rerank / decisions / systemone / tts / transcription）"
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::ImagesGenerations => "images_generations",
            Self::ImagesEdits => "images_edits",
            Self::Embeddings => "embeddings",
            Self::Rerank => "rerank",
            Self::Decisions => "decisions",
            Self::SystemOne => "systemone",
            Self::Tts => "tts",
            Self::Transcription => "transcription",
        }
    }

    fn image_operation(self) -> Option<image_models::ImageOperation> {
        match self {
            Self::ImagesGenerations => Some(image_models::ImageOperation::Generate),
            Self::ImagesEdits => Some(image_models::ImageOperation::Edit),
            _ => None,
        }
    }

    fn is_image(self) -> bool {
        self.image_operation().is_some()
    }
}

/// 从请求体里取一段可选文本（去空白、截断到上限；非字符串按空处理）。
fn text_field(body: &Value, key: &str, limit: usize) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .map(|text| pipeline::truncate_chars(text, limit))
        .unwrap_or_default()
}

/// 解析测试超时（秒）：缺省或为 null 时使用默认 360 秒，允许范围 10..=600 秒。
fn parse_timeout_secs(body: &Value) -> Result<Duration, String> {
    let Some(raw) = body.get("timeout_secs") else {
        return Ok(TEST_TIMEOUT);
    };
    if raw.is_null() {
        return Ok(TEST_TIMEOUT);
    }
    let parsed = raw
        .as_u64()
        .or_else(|| {
            raw.as_i64()
                .and_then(|v| if v >= 0 { Some(v as u64) } else { None })
        })
        .or_else(|| {
            raw.as_str()
                .and_then(|text| text.trim().parse::<u64>().ok())
        });
    let Some(secs) = parsed else {
        return Err(format!(
            "超时时间需为 {MIN_TEST_TIMEOUT_SECS} 到 {MAX_TEST_TIMEOUT_SECS} 之间的整数（秒）"
        ));
    };
    if !(MIN_TEST_TIMEOUT_SECS..=MAX_TEST_TIMEOUT_SECS).contains(&secs) {
        return Err(format!(
            "超时时间需在 {MIN_TEST_TIMEOUT_SECS} 到 {MAX_TEST_TIMEOUT_SECS} 秒之间"
        ));
    }
    Ok(Duration::from_secs(secs))
}

/// 组装标准 Chat Completions 下游请求体。
///
/// 思考等级留空时不写字段；填入时模拟客户端指定 `reasoning_effort`。
/// 与真实请求一致，模型管理中已生效的等级绑定仍优先覆盖该值。
fn build_chat_body(
    model: &str,
    prompt: &str,
    system_prompt: &str,
    reasoning: &str,
    stream: bool,
) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    if !system_prompt.is_empty() {
        messages.push(json!({ "role": "system", "content": system_prompt }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    let mut body = json!({
        "model": model,
        "messages": messages,
        // 下游的意愿（`stream` 为 false 时转发层仍会以 stream:true 打上游、
        // 再聚合回 JSON —— 与真实客户端要非流式时走的是同一条路）
        "stream": stream,
    });
    if !reasoning.is_empty() {
        if let Some(object) = body.as_object_mut() {
            object.insert(
                "reasoning_effort".to_string(),
                Value::String(reasoning.to_string()),
            );
        }
    }
    body
}

/// 组装 OpenAI Responses 下游请求体（对应 `POST /v1/responses`）。
fn build_responses_body(
    model: &str,
    prompt: &str,
    system_prompt: &str,
    reasoning: &str,
    stream: bool,
) -> Value {
    let mut body = json!({
        "model": model,
        "input": prompt,
        "stream": stream,
    });
    if let Some(object) = body.as_object_mut() {
        if !system_prompt.is_empty() {
            object.insert(
                "instructions".to_string(),
                Value::String(system_prompt.to_string()),
            );
        }
        if !reasoning.is_empty() {
            object.insert("reasoning".to_string(), json!({ "effort": reasoning }));
        }
    }
    body
}

/// 组装 Anthropic Messages 下游请求体（对应 `POST /v1/messages`）。
fn build_anthropic_body(
    model: &str,
    prompt: &str,
    system_prompt: &str,
    reasoning: &str,
    stream: bool,
) -> Value {
    let mut body = json!({
        "model": model,
        "max_tokens": 8192,
        "messages": [
            { "role": "user", "content": prompt }
        ],
        "stream": stream,
    });
    if let Some(object) = body.as_object_mut() {
        if !system_prompt.is_empty() {
            object.insert(
                "system".to_string(),
                Value::String(system_prompt.to_string()),
            );
        }
        if !reasoning.is_empty() {
            object.insert("thinking".to_string(), json!({ "type": "enabled" }));
            object.insert("output_config".to_string(), json!({ "effort": reasoning }));
        }
    }
    body
}

/// 组装 Google Gemini 下游请求体（对应 `POST /v1beta/models/{model}:generateContent`）。
fn build_gemini_body(
    model: &str,
    prompt: &str,
    system_prompt: &str,
    reasoning: &str,
) -> Value {
    let mut body = json!({
        "contents": [
            { "role": "user", "parts": [{ "text": prompt }] }
        ],
    });
    if !system_prompt.is_empty() {
        if let Some(object) = body.as_object_mut() {
            object.insert(
                "systemInstruction".to_string(),
                json!({ "parts": [{ "text": system_prompt }] }),
            );
        }
    }
    if !reasoning.is_empty() {
        gemini::set_thinking_effort(&mut body, model, reasoning);
    }
    body
}

/// 按所选协议构造「下游原始请求体」与「入站翻译后的 Chat 转发请求体」。
fn build_protocol_request(
    protocol: TestProtocol,
    model: &str,
    prompt: &str,
    system_prompt: &str,
    reasoning: &str,
    stream: bool,
) -> Result<(Value, Value), String> {
    match protocol {
        TestProtocol::ChatCompletions => {
            let chat = build_chat_body(model, prompt, system_prompt, reasoning, stream);
            Ok((chat.clone(), chat))
        }
        TestProtocol::Responses => {
            let req = build_responses_body(model, prompt, system_prompt, reasoning, stream);
            let chat = responses::chat_from_responses(&req)?;
            Ok((req, chat))
        }
        TestProtocol::Anthropic => {
            let req = build_anthropic_body(model, prompt, system_prompt, reasoning, stream);
            let mut chat = anthropic::chat_from_anthropic(&req)?;
            // 测试弹窗里用户显式选定的思考档位（如 CatPaw 的 max / minimal）直接取自
            // 该模型的声明档位，保持原值写进 reasoning_effort，避免被通用映射改名
            if !reasoning.is_empty() {
                if let Some(object) = chat.as_object_mut() {
                    object.insert(
                        "reasoning_effort".to_string(),
                        Value::String(reasoning.to_string()),
                    );
                }
            }
            Ok((req, chat))
        }
        TestProtocol::Gemini => {
            let req = build_gemini_body(model, prompt, system_prompt, reasoning);
            let mut chat = gemini::chat_from_gemini(&req, model)?;
            if let Some(object) = chat.as_object_mut() {
                object.insert("stream".to_string(), Value::Bool(stream));
                if !reasoning.is_empty() {
                    object.insert(
                        "reasoning_effort".to_string(),
                        Value::String(reasoning.to_string()),
                    );
                }
            }
            Ok((req, chat))
        }
        TestProtocol::ImagesGenerations | TestProtocol::ImagesEdits => {
            Err("图片协议由 model_test_images 单独构造".to_string())
        }
        TestProtocol::Embeddings => {
            let req = json!({
                "model": model,
                "input": prompt,
            });
            Ok((req.clone(), req))
        }
        TestProtocol::Rerank => {
            let req = json!({
                "model": model,
                "query": prompt,
                "documents": [
                    format!("关于「{prompt}」的直接相关说明文档"),
                    "这是一条用于对比打分的无关占位文档",
                ],
                "top_n": 2,
                "return_documents": false,
            });
            Ok((req.clone(), req))
        }
        TestProtocol::Decisions => {
            let req = json!({
                "model": model,
                "input": prompt,
                "questions": [
                    {
                        "type": "predicate",
                        "name": "is_urgent",
                        "instructions": "这段内容是否表达紧急或需要优先处理？"
                    },
                    {
                        "type": "choice",
                        "name": "category",
                        "instructions": "这段内容更接近哪类主题？",
                        "choices": [
                            { "value": "technical", "description": "技术、故障或研发相关" },
                            { "value": "general", "description": "日常沟通、问候或普通咨询" }
                        ]
                    }
                ]
            });
            Ok((req.clone(), req))
        }
        TestProtocol::Tts => {
            // 语音合成测试：一段固定短句，够验证「连得通、拿得到音频」。
            let req = json!({
                "model": model,
                "input": prompt,
            });
            Ok((req.clone(), req))
        }
        TestProtocol::Transcription => {
            // 语音转写测试：内置 0.5 秒 16kHz 单声道 PCM WAV，无需用户上传音频即可验通上游。
            let wav = super::transcriptions::synthetic_test_wav();
            let mut fields = Vec::new();
            let trimmed_prompt = prompt.trim();
            if !trimmed_prompt.is_empty() && trimmed_prompt != DEFAULT_TEST_PROMPT {
                fields.push(("prompt".to_string(), trimmed_prompt.to_string()));
            }
            let (payload, summary) = super::transcriptions::build_internal_payload(
                model,
                "connectivity-test.wav",
                "audio/wav",
                &wav,
                &fields,
            );
            Ok((summary, payload))
        }
        TestProtocol::SystemOne => {
            let req = json!({
                "model": model,
                "state": prompt,
                "questions": {
                    "is_urgent": {
                        "type": "noul",
                        "instructions": "这段内容是否表达紧急或需要优先处理？"
                    },
                    "category": {
                        "type": "choice",
                        "instructions": "这段内容更接近哪类主题？",
                        "criteria": {
                            "technical": "技术、故障或研发相关",
                            "general": "日常沟通、问候或普通咨询"
                        }
                    }
                }
            });
            Ok((req.clone(), req))
        }
    }
}

fn summarize_decision_completion(protocol: TestProtocol, response: &Value) -> String {
    let mut parts = Vec::new();
    match protocol {
        TestProtocol::Decisions => {
            let Some(answers) = response.get("answers").and_then(Value::as_array) else {
                return "决策评估完成，但响应缺少 answers 数组".to_string();
            };
            for item in answers.iter().take(4) {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("question");
                match item.get("type").and_then(Value::as_str).unwrap_or("") {
                    "predicate" | "noul" => {
                        if let Some(prob) = item
                            .get("probability")
                            .or_else(|| item.get("noul"))
                            .and_then(Value::as_f64)
                        {
                            parts.push(format!("{name}={:.1}%", prob * 100.0));
                        }
                    }
                    "choice" => {
                        let choice = item.get("choice").and_then(Value::as_str).unwrap_or("-");
                        if let Some(conf) = item.get("confidence").and_then(Value::as_f64) {
                            parts.push(format!("{name}={choice} ({:.1}%)", conf * 100.0));
                        } else {
                            parts.push(format!("{name}={choice}"));
                        }
                    }
                    "score" => {
                        if let Some(score) = item.get("score").and_then(Value::as_f64) {
                            parts.push(format!("{name}={score:.2}"));
                        }
                    }
                    _ => {}
                }
            }
            if parts.is_empty() {
                format!("决策评估完成（Decisions），共返回 {} 项结果", answers.len())
            } else {
                format!("决策评估完成（Decisions）：{}", parts.join("；"))
            }
        }
        _ => {
            let Some(answers) = response.get("answers").and_then(Value::as_object) else {
                return "决策评估完成，但响应缺少 answers 对象".to_string();
            };
            for (name, item) in answers.iter().take(4) {
                match item.get("type").and_then(Value::as_str).unwrap_or("") {
                    "noul" | "predicate" => {
                        if let Some(prob) = item
                            .get("noul")
                            .or_else(|| item.get("probability"))
                            .and_then(Value::as_f64)
                        {
                            parts.push(format!("{name}={:.1}%", prob * 100.0));
                        }
                    }
                    "choice" => {
                        let choice = item.get("choice").and_then(Value::as_str).unwrap_or("-");
                        if let Some(conf) = item.get("confidence").and_then(Value::as_f64) {
                            parts.push(format!("{name}={choice} ({:.1}%)", conf * 100.0));
                        } else {
                            parts.push(format!("{name}={choice}"));
                        }
                    }
                    "score" => {
                        if let Some(score) = item.get("score").and_then(Value::as_f64) {
                            parts.push(format!("{name}={score:.2}"));
                        }
                    }
                    _ => {}
                }
            }
            if parts.is_empty() {
                format!("决策评估完成（System One），共返回 {} 项结果", answers.len())
            } else {
                format!("决策评估完成（System One）：{}", parts.join("；"))
            }
        }
    }
}

fn summarize_rerank_completion(response: &Value) -> String {
    let Some(results) = response.get("results").and_then(Value::as_array) else {
        return "重排完成，但响应缺少 results 数组".to_string();
    };
    let top = results
        .iter()
        .take(3)
        .filter_map(|item| {
            let index = item.get("index").and_then(Value::as_u64)?;
            let score = item
                .get("relevance_score")
                .or_else(|| item.get("score"))
                .and_then(Value::as_f64);
            Some(match score {
                Some(score) => format!("文档 #{index} (相关度 {score:.4})"),
                None => format!("文档 #{index}"),
            })
        })
        .collect::<Vec<_>>()
        .join("、");
    if top.is_empty() {
        format!("重排完成，共返回 {} 条结果", results.len())
    } else {
        format!(
            "重排完成，共返回 {} 条结果（排序前 {}：{top}）",
            results.len(),
            results.len().min(3)
        )
    }
}

fn summarize_embedding_completion(response: &Value) -> String {
    let items = response.get("data").and_then(Value::as_array);
    let count = items.map_or(0, Vec::len);
    let first = items.and_then(|list| list.first()).and_then(|item| item.get("embedding"));
    match first {
        Some(Value::Array(vector)) => {
            let preview = vector
                .iter()
                .take(4)
                .filter_map(|value| value.as_f64().map(|num| format!("{num:.4}")))
                .collect::<Vec<_>>()
                .join(", ");
            if preview.is_empty() {
                format!("已生成 {count} 条嵌入向量（维度 {}）", vector.len())
            } else {
                format!(
                    "已生成 {count} 条嵌入向量（维度 {}，前几维示例: [{preview}, ...]）",
                    vector.len()
                )
            }
        }
        Some(Value::String(encoded)) => format!(
            "已生成 {count} 条嵌入向量（Base64 编码，长度 {} 字符）",
            encoded.len()
        ),
        _ => format!("已生成 {count} 条嵌入结果"),
    }
}

/// 从 chat 响应体里取一段文本（`choices[0].message.<key>`；没有则空串）。
fn message_field(completion: &Value, key: &str) -> String {
    completion
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 从 Responses 响应体里提取回复正文与思考摘要。
fn extract_responses_fields(response: &Value) -> (String, String) {
    let mut reply = response
        .get("output_text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut message_parts: Vec<String> = Vec::new();
    if let Some(output) = response.get("output").and_then(Value::as_array) {
        for item in output {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "reasoning" => {
                    if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                        for part in summary {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                if !text.is_empty() {
                                    reasoning_parts.push(text.to_string());
                                }
                            }
                        }
                    }
                }
                "message" => {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for part in content {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                if !text.is_empty() {
                                    message_parts.push(text.to_string());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if reply.is_empty() && !message_parts.is_empty() {
        reply = message_parts.join("");
    }
    (reply, reasoning_parts.join(""))
}

/// 从 Anthropic Messages 响应体里提取回复正文与思考过程。
fn extract_anthropic_fields(response: &Value) -> (String, String) {
    let mut text_parts: Vec<String> = Vec::new();
    let mut thinking_parts: Vec<String> = Vec::new();
    if let Some(content) = response.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            text_parts.push(text.to_string());
                        }
                    }
                }
                "thinking" => {
                    if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                        if !thinking.is_empty() {
                            thinking_parts.push(thinking.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (text_parts.join(""), thinking_parts.join(""))
}

/// 从 Gemini 响应体里提取回复正文与思考过程。
fn extract_gemini_fields(response: &Value) -> (String, String) {
    let mut text_parts: Vec<String> = Vec::new();
    let mut thinking_parts: Vec<String> = Vec::new();
    if let Some(parts) = response
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
    {
        for part in parts {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                thinking_parts.push(text.to_string());
            } else {
                text_parts.push(text.to_string());
            }
        }
    }
    (text_parts.join(""), thinking_parts.join(""))
}

/// 把聚合后的 Chat Completion 按所选下游协议翻译并提取结果。
fn translate_completion(
    protocol: TestProtocol,
    model: &str,
    protocol_request: &Value,
    status: i64,
    chat_completion: Value,
) -> TestOutcome {
    match protocol {
        TestProtocol::ChatCompletions => TestOutcome {
            status,
            error: None,
            reply: message_field(&chat_completion, "content"),
            reasoning_text: message_field(&chat_completion, "reasoning_content"),
            raw_response: pipeline::capture_raw_json(&chat_completion),
            images: Vec::new(),
        },
        TestProtocol::Responses => {
            let response_body =
                responses::responses_from_chat(&chat_completion, model, protocol_request, false);
            let raw_response = pipeline::capture_raw_json(&response_body);
            if response_body.get("status").and_then(Value::as_str) == Some("failed") {
                let message = response_body
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("Responses 协议转换返回 failed 状态")
                    .to_string();
                return TestOutcome {
                    status: 502,
                    error: Some(message),
                    reply: String::new(),
                    reasoning_text: String::new(),
                    raw_response,
                    images: Vec::new(),
                };
            }
            let (reply, reasoning_text) = extract_responses_fields(&response_body);
            TestOutcome {
                status,
                error: None,
                reply,
                reasoning_text,
                raw_response,
                images: Vec::new(),
            }
        }
        TestProtocol::Anthropic => {
            let response_body = anthropic::anthropic_from_chat(&chat_completion, model);
            let raw_response = pipeline::capture_raw_json(&response_body);
            let (reply, reasoning_text) = extract_anthropic_fields(&response_body);
            TestOutcome {
                status,
                error: None,
                reply,
                reasoning_text,
                raw_response,
                images: Vec::new(),
            }
        }
        TestProtocol::Gemini => {
            let response_body = gemini::gemini_from_chat(&chat_completion, model);
            let raw_response = pipeline::capture_raw_json(&response_body);
            let (reply, reasoning_text) = extract_gemini_fields(&response_body);
            TestOutcome {
                status,
                error: None,
                reply,
                reasoning_text,
                raw_response,
                images: Vec::new(),
            }
        }
        TestProtocol::ImagesGenerations | TestProtocol::ImagesEdits => TestOutcome {
            status: 502,
            error: Some("图片协议响应未经过图片归一化通道".to_string()),
            reply: String::new(),
            reasoning_text: String::new(),
            raw_response: pipeline::capture_raw_json(&chat_completion),
            images: Vec::new(),
        },
        TestProtocol::Embeddings => TestOutcome {
            status,
            error: None,
            reply: summarize_embedding_completion(&chat_completion),
            reasoning_text: String::new(),
            raw_response: pipeline::capture_raw_json(&chat_completion),
            images: Vec::new(),
        },
        TestProtocol::Rerank => TestOutcome {
            status,
            error: None,
            reply: summarize_rerank_completion(&chat_completion),
            reasoning_text: String::new(),
            raw_response: pipeline::capture_raw_json(&chat_completion),
            images: Vec::new(),
        },
        TestProtocol::Tts => {
            let encoded = chat_completion
                .get("audio")
                .and_then(Value::as_str)
                .unwrap_or("");
            let content_type = chat_completion
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("audio/wav");
            match base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                encoded.trim(),
            ) {
                Ok(bytes) if !bytes.is_empty() => TestOutcome {
                    status,
                    error: None,
                    reply: format!("语音合成成功：{} 字节（{}）", bytes.len(), content_type),
                    reasoning_text: String::new(),
                    raw_response: Some(
                        json!({ "bytes": bytes.len(), "contentType": content_type }).to_string(),
                    ),
                    images: Vec::new(),
                },
                _ => TestOutcome {
                    status: 502,
                    error: Some("上游未返回有效音频".to_string()),
                    reply: String::new(),
                    reasoning_text: String::new(),
                    raw_response: None,
                    images: Vec::new(),
                },
            }
        }
        TestProtocol::Transcription => {
            let content_type = chat_completion
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("application/json");
            let encoded = chat_completion
                .get("bodyBase64")
                .and_then(Value::as_str)
                .unwrap_or("");
            let decoded = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                encoded.trim(),
            );
            let raw_response = decoded
                .as_ref()
                .ok()
                .and_then(|bytes| pipeline::capture_raw_body(bytes));
            let text = chat_completion
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let reply = if !text.is_empty() {
                format!("语音转写成功：{text}")
            } else if let Ok(bytes) = decoded {
                format!(
                    "语音转写连通正常（测试静音音频返回空文本，响应 {} 字节，{}）",
                    bytes.len(),
                    content_type
                )
            } else {
                return TestOutcome {
                    status: 502,
                    error: Some("上游未返回有效的语音转写响应".to_string()),
                    reply: String::new(),
                    reasoning_text: String::new(),
                    raw_response: None,
                    images: Vec::new(),
                };
            };
            TestOutcome {
                status,
                error: None,
                reply,
                reasoning_text: String::new(),
                raw_response,
                images: Vec::new(),
            }
        }
        TestProtocol::Decisions | TestProtocol::SystemOne => TestOutcome {
            status,
            error: None,
            reply: summarize_decision_completion(protocol, &chat_completion),
            reasoning_text: String::new(),
            raw_response: pipeline::capture_raw_json(&chat_completion),
            images: Vec::new(),
        },
    }
}

/// 解析本次测试的临时节点覆盖（`proxy` 字段）：
///   - `""` / `"follow"`：跟随账号自身配置（`None`）
///   - `"system"`：本次强制走系统代理（`Some(ProxyOverride::SystemProxy)`）
///   - `"direct"` / `"none"`：本次强制直连（`Some(ProxyOverride::Direct)`）
///   - `"pool:<id>"` 或 `"<id>"`：解析代理池条目（`Some(ProxyOverride::Proxy(proxy))`）
fn parse_proxy_override(
    raw: &str,
) -> Result<(Option<ProxyOverride>, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("follow") {
        return Ok((None, None));
    }
    if trimmed.eq_ignore_ascii_case("system") {
        return Ok((Some(ProxyOverride::SystemProxy), Some("系统代理".to_string())));
    }
    if trimmed.eq_ignore_ascii_case("direct") || trimmed.eq_ignore_ascii_case("none") {
        return Ok((Some(ProxyOverride::Direct), Some("直连".to_string())));
    }
    let proxy_id = trimmed.strip_prefix("pool:").unwrap_or(trimmed).trim();
    if proxy_id.is_empty() {
        return Err("缺少代理池节点 id".to_string());
    }
    let resolved = crate::server::core::proxy_pool::resolve_for_test(proxy_id)?;
    let label = if resolved.label.is_empty() {
        format!(
            "{} {}:{}",
            resolved.protocol.to_uppercase(),
            resolved.host,
            resolved.port.unwrap_or(0)
        )
    } else {
        resolved.label.clone()
    };
    Ok((Some(ProxyOverride::Proxy(resolved)), Some(label)))
}

/// 这一次测试跑出来的结论（三路结果收敛成同一个形态）。
struct TestOutcome {
    status: i64,
    error: Option<String>,
    reply: String,
    reasoning_text: String,
    raw_response: Option<String>,
    images: Vec<Value>,
}

fn allows_restricted_model_test(panel_auth_enabled: bool, has_admin_session: bool, key_restricted: bool) -> bool {
    !panel_auth_enabled || has_admin_session || !key_restricted
}

/// POST /api/models/test
pub async fn run_model_test(State(state): State<ServerState>, headers: HeaderMap, body: Bytes) -> Response {
    let access = match super::model_access::authenticate_call(&headers, super::model_access::MODEL_TEST) {
        Ok(access) => access,
        Err(error) => return error.payload_response(),
    };
    let payload = match parse_body(&body) {
        Ok(payload) => payload,
        Err(error) => return errors::management_error(400, error.message),
    };
    let provider = text_field(&payload, "provider", 64);
    let model = text_field(&payload, "model", 128);
    if provider.is_empty() {
        return errors::management_error(400, "缺少 provider");
    }
    if model.is_empty() {
        return errors::management_error(400, "缺少 model");
    }
    let is_image = image_models::provider_model_is_image(&provider, &model);
    let supports_image_gen = is_image
        && image_models::provider_model_supports_operation(
            &provider,
            &model,
            image_models::ImageOperation::Generate,
        );
    let supports_image_edit = is_image
        && image_models::provider_model_supports_operation(
            &provider,
            &model,
            image_models::ImageOperation::Edit,
        );
    let default_image_protocol = if supports_image_gen {
        Some(TestProtocol::ImagesGenerations)
    } else if supports_image_edit {
        Some(TestProtocol::ImagesEdits)
    } else {
        None
    };
    let is_embedding =
        crate::server::core::providers::embeddings::provider_model_is_embedding(&provider, &model);
    let is_rerank =
        crate::server::core::providers::rerank::provider_model_is_rerank(&provider, &model);
    let is_decision =
        crate::server::core::providers::decisions::provider_model_is_decision(&provider, &model);
    let is_tts =
        crate::server::core::providers::speech::provider_model_is_speech(&provider, &model);
    let is_transcription =
        crate::server::core::providers::transcription::provider_model_is_transcription(&provider, &model);
    let default_decision_protocol = if is_decision {
        crate::server::core::custom_providers::effective_protocol_for(&provider, Some(&model))
            .as_deref()
            .and_then(|proto| {
                if proto.eq_ignore_ascii_case(crate::server::core::custom_providers::PROTOCOL_SYSTEMONE) {
                    Some(TestProtocol::SystemOne)
                } else if proto.eq_ignore_ascii_case(crate::server::core::custom_providers::PROTOCOL_DECISIONS) {
                    Some(TestProtocol::Decisions)
                } else {
                    None
                }
            })
            .unwrap_or(TestProtocol::Decisions)
    } else {
        TestProtocol::Decisions
    };
    let protocol_raw = text_field(&payload, "protocol", 32);
    let early_protocol = if protocol_raw.is_empty() && is_image {
        default_image_protocol
            .unwrap_or(TestProtocol::ImagesGenerations)
            .as_str()
    } else if protocol_raw.is_empty() && is_embedding {
        "embeddings"
    } else if protocol_raw.is_empty() && is_rerank {
        "rerank"
    } else if protocol_raw.is_empty() && is_tts {
        "tts"
    } else if protocol_raw.is_empty() && is_transcription {
        "transcription"
    } else if protocol_raw.is_empty() && is_decision {
        default_decision_protocol.as_str()
    } else {
        TestProtocol::parse(&protocol_raw)
            .map(TestProtocol::as_str)
            .unwrap_or("chat_completions")
    };
    let key_scope = access.scope.clone().unwrap_or_default();
    let has_admin_session = crate::server::access::session_valid(&headers)
        || crate::server::access::local_session_valid(&headers);
    if !allows_restricted_model_test(
        crate::server::access::panel_auth_enabled(),
        has_admin_session,
        key_scope.is_restricted(),
    ) {
        let error = errors::GatewayError::with_status(
            403,
            "受限 API Key 需使用管理员会话登录面板后才能测试模型",
        )
        .with_code("management_access_denied");
        pipeline::record_early_failure(&state, logging::now_ms(), &model, "", early_protocol, &access.source, &error);
        return error.payload_response();
    }
    if !key_scope.allows_test_model(&provider, &model) {
        let error = errors::GatewayError::with_status(404, format!("模型 '{model}' 不在这把网关 Key 的可用模型列表里"))
            .with_code("model_not_found");
        pipeline::record_early_failure(&state, logging::now_ms(), &model, "", early_protocol, &access.source, &error);
        return error.payload_response();
    }
    let Some(test_scope) = key_scope.for_test_provider(&provider) else {
        let error = errors::GatewayError::with_status(403, format!("提供商 '{provider}' 不在这把网关 Key 的可用提供商列表里"));
        pipeline::record_early_failure(&state, logging::now_ms(), &model, "", early_protocol, &access.source, &error);
        return error.payload_response();
    };
    // 模型必须**这一家认识**：清单里没有它时，转发层的收窄会以「不在这把网关
    // Key 的可用提供商列表里」收场 —— 那句话对测试场景毫无信息量，这里先拒掉
    // 并说清下一步（多半是清单没刷新，或者模型名被上游改名了）
    let carriers = catalog::providers_for_model(&model);
    if !carriers.iter().any(|id| id.eq_ignore_ascii_case(&provider)) {
        return errors::management_error(
            400,
            format!(
                "{provider} 的当前清单里没有模型 {model}：先点「获取模型」刷新清单，或确认模型名没被上游改名"
            ),
        );
    }
    let protocol = if protocol_raw.is_empty() && is_image {
        match default_image_protocol {
            Some(protocol) => protocol,
            None => {
                return errors::management_error(
                    400,
                    "该提供商当前未启用图片生成或图片编辑通道，请检查并更新提供商插件",
                );
            }
        }
    } else if protocol_raw.is_empty() && is_embedding {
        TestProtocol::Embeddings
    } else if protocol_raw.is_empty() && is_rerank {
        TestProtocol::Rerank
    } else if protocol_raw.is_empty() && is_tts {
        TestProtocol::Tts
    } else if protocol_raw.is_empty() && is_transcription {
        TestProtocol::Transcription
    } else if protocol_raw.is_empty() && is_decision {
        default_decision_protocol
    } else {
        match TestProtocol::parse(&protocol_raw) {
            Ok(protocol) => protocol,
            Err(message) => return errors::management_error(400, message),
        }
    };
    if is_image {
        if !protocol.is_image() {
            return errors::management_error(
                400,
                "图片模型请使用图片生成（/v1/images/generations）或图片编辑（/v1/images/edits）协议测试",
            );
        }
        if protocol == TestProtocol::ImagesGenerations && !supports_image_gen {
            return errors::management_error(
                400,
                if supports_image_edit {
                    "该模型仅支持图片编辑，请切换为图片编辑（/v1/images/edits）协议测试"
                } else {
                    "该提供商当前未启用图片生成通道，请检查并更新提供商插件"
                },
            );
        }
        if protocol == TestProtocol::ImagesEdits && !supports_image_edit {
            return errors::management_error(
                400,
                if supports_image_gen {
                    "该模型不支持图片编辑，请切换为图片生成（/v1/images/generations）协议测试"
                } else {
                    "该提供商当前未启用图片编辑通道，请检查并更新提供商插件"
                },
            );
        }
    }
    if !is_image && protocol.is_image() {
        return errors::management_error(
            400,
            "当前模型未配置为图片协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    if is_embedding && protocol != TestProtocol::Embeddings {
        return errors::management_error(
            400,
            "嵌入模型请使用 Embeddings（/v1/embeddings）协议测试",
        );
    }
    if is_rerank && protocol != TestProtocol::Rerank {
        return errors::management_error(
            400,
            "重排模型请使用 Rerank（/v1/rerank）协议测试",
        );
    }
    if is_decision && !matches!(protocol, TestProtocol::Decisions | TestProtocol::SystemOne) {
        return errors::management_error(
            400,
            "决策模型请使用 Decisions（/v1/decisions）或 System One（/v1/systemone）协议测试",
        );
    }
    if is_tts && protocol != TestProtocol::Tts {
        return errors::management_error(
            400,
            "语音合成模型请使用 Speech（/v1/audio/speech）协议测试",
        );
    }
    if !is_tts && protocol == TestProtocol::Tts {
        return errors::management_error(
            400,
            "当前模型未配置为语音合成协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    if is_transcription && protocol != TestProtocol::Transcription {
        return errors::management_error(
            400,
            "语音转写模型请使用 Transcription（/v1/audio/transcriptions）协议测试",
        );
    }
    if !is_transcription && protocol == TestProtocol::Transcription {
        return errors::management_error(
            400,
            "当前模型未配置为语音转写协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    if !is_embedding && protocol == TestProtocol::Embeddings {
        return errors::management_error(
            400,
            "当前模型未配置为嵌入协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    if !is_rerank && protocol == TestProtocol::Rerank {
        return errors::management_error(
            400,
            "当前模型未配置为重排协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    if !is_decision && matches!(protocol, TestProtocol::Decisions | TestProtocol::SystemOne) {
        return errors::management_error(
            400,
            "当前模型未配置为决策协议，请切换为对应协议测试，或在模型管理中调整请求协议",
        );
    }
    let account_id = text_field(&payload, "account_id", 128);
    let timeout = match parse_timeout_secs(&payload) {
        Ok(timeout) => timeout,
        Err(message) => return errors::management_error(400, message),
    };
    let proxy_raw = text_field(&payload, "proxy", 128);
    let (proxy_override, proxy_label) = match parse_proxy_override(&proxy_raw) {
        Ok(parsed) => parsed,
        Err(reason) => {
            // 选中的代理池节点不可用（如 Clash 监听器未启动、节点已被删除）时，
            // 按测试失败结论（HTTP 200 + status=400）返回，前端结果层直接展示原因
            return ok_json(json!({
                "success": false,
                "status": 400,
                "error": reason,
                "reply": "",
                "reasoning": "",
                "provider": provider,
                "model": model,
                "protocol": protocol.as_str(),
                "proxy": Value::Null,
                "account_id": if account_id.is_empty() { Value::Null } else { Value::String(account_id) },
                "account_name": Value::Null,
                "upstream_model": Value::Null,
                "upstream_reasoning": Value::Null,
                "duration_ms": 0,
                "ttfb_ms": Value::Null,
                "attempts": 1,
                "prompt_tokens": 0,
                "completion_tokens": 0,
                "total_tokens": 0,
            }));
        }
    };
    let prompt = {
        let text = text_field(&payload, "prompt", MAX_PROMPT_CHARS);
        if text.is_empty() {
            match protocol {
                TestProtocol::ImagesGenerations => {
                    model_test_images::DEFAULT_IMAGE_GENERATE_PROMPT.to_string()
                }
                TestProtocol::ImagesEdits => {
                    model_test_images::DEFAULT_IMAGE_EDIT_PROMPT.to_string()
                }
                TestProtocol::Tts => DEFAULT_TEST_TTS_PROMPT.to_string(),
                TestProtocol::Transcription => String::new(),
                _ => DEFAULT_TEST_PROMPT.to_string(),
            }
        } else {
            text
        }
    };
    let system_prompt = text_field(&payload, "system_prompt", MAX_PROMPT_CHARS);
    let reasoning = text_field(&payload, "reasoning", 32);
    // 缺省按流式（与前端默认一致）：流式才看得到首字延迟，而那是这个测试
    // 最有价值的一个读数；图片、嵌入、重排与决策请求固定非流式
    let stream = if matches!(
        protocol,
        TestProtocol::ImagesGenerations
            | TestProtocol::ImagesEdits
            | TestProtocol::Embeddings
            | TestProtocol::Rerank
            | TestProtocol::Decisions
            | TestProtocol::SystemOne
            | TestProtocol::Tts
            | TestProtocol::Transcription
    ) {
        false
    } else {
        payload.get("stream").and_then(Value::as_bool).unwrap_or(true)
    };
    let live_stream = payload
        .get("live_stream")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && stream
        && matches!(
            protocol,
            TestProtocol::ChatCompletions
                | TestProtocol::Responses
                | TestProtocol::Anthropic
                | TestProtocol::Gemini
        );

    let built_request = if let Some(operation) = protocol.image_operation() {
        let size_raw = text_field(&payload, "size", 32);
        match model_test_images::parse_size(&size_raw) {
            Ok(size) => {
                model_test_images::build_request(
                    operation,
                    &model,
                    &prompt,
                    size.as_deref(),
                    &payload,
                )
                .await
            }
            Err(message) => Err(message),
        }
    } else {
        build_protocol_request(
            protocol,
            &model,
            &prompt,
            &system_prompt,
            &reasoning,
            stream,
        )
    };
    let (protocol_request, request_body) = match built_request {
        Ok(pair) => pair,
        Err(message) => {
            return ok_json(json!({
                "success": false,
                "status": 400,
                "error": message,
                "reply": "",
                "reasoning": "",
                "provider": provider,
                "model": model,
                "protocol": protocol.as_str(),
                "proxy": proxy_label,
                "account_id": if account_id.is_empty() { Value::Null } else { Value::String(account_id) },
                "account_name": Value::Null,
                "upstream_model": Value::Null,
                "upstream_reasoning": Value::Null,
                "duration_ms": 0,
                "ttfb_ms": Value::Null,
                "attempts": 1,
                "prompt_tokens": 0,
                "completion_tokens": 0,
                "total_tokens": 0,
            }));
        }
    };

    let started_at = logging::now_ms();
    // ── 关联 id 由**前端**给（`test_id`），拿不到才自己生成 ─────────
    // 为什么：前端要在测试跑着的时候就能把它掐掉，而掐的手法是既有的
    // 「终止请求」（`POST /api/stats/requests/terminate?id=`，按 id 置位取消
    // 令牌）—— 那条接口要一个 id，而桌面壳的桥（`invoke('api_request')`）
    // **没有 abort**：前端无法取消一次已经在跑的 invoke。于是把 id 的生成
    // 权交给前端：它先造一个 id、连同请求一起发上来，测试期间就能用同一个
    // id 去终止（请求日志里那一行的 id 也是它，三处对齐）。
    //
    // `ensure_id` 只在 id 为空时才写入，所以有前端 id 时要用**没带 id 的**
    // 槽位（`new`），否则会保留自己生成的那个
    let given_id = text_field(&payload, "test_id", 64);
    let telemetry = Arc::new(RequestTelemetry::new_with_model_key(access.key_source));
    telemetry.capture_prompt_request(&access.source, &model);
    if !given_id.is_empty() {
        telemetry.ensure_id(&given_id);
    }
    let test_id = telemetry.id();
    // 「进行中」行：与真实请求同一处时点（解析成功、转发开始前）。
    // `is_test = true` 一路带下去 —— 报表排除它、请求日志标记它。
    // 测试来源与实际通过鉴权的 Key 身份一起记录。
    super::request_prepare::record_started(state.request_stats(), &test_id, started_at, &model, &model, &reasoning, protocol.as_str(), &access.source, true).await;
    if let Some(token) = cancellation::register(&test_id) {
        telemetry.set_cancel_token(token);
    }
    // 断线兜底：handler 被取消（前端关掉结果弹窗 = abort 掉 fetch）时补 408 终态。
    // 正常路径必须显式 `complete()`，见下面两条出口
    let guard = DisconnectGuard::new(state.request_stats(), telemetry.clone(), started_at);
    // 请求日志的下游请求原文记录按所选协议组装出的请求体（预览对话可直接还原气泡）；
    // 与真实流量同一道闸：仅调试模式开启时采集（见 `capture_raw_json`）
    let raw_request = pipeline::capture_raw_json(&protocol_request);

    if live_stream {
        return run_live_stream_response(
            state,
            telemetry,
            guard,
            started_at,
            provider,
            model,
            reasoning,
            account_id,
            protocol,
            protocol_request,
            request_body,
            proxy_override,
            proxy_label,
            test_scope,
            timeout,
            stream,
            access.source,
            raw_request,
        );
    }

    let outcome = run_forward(
        &state,
        &telemetry,
        &account_id,
        protocol,
        &model,
        &protocol_request,
        request_body,
        stream,
        proxy_override,
        test_scope,
        timeout,
        None,
    )
    .await;
    ok_json(finalize_test_response(
        &state,
        &telemetry,
        guard,
        started_at,
        provider,
        model,
        reasoning,
        protocol,
        proxy_label,
        stream,
        access.source,
        raw_request,
        outcome,
    ))
}

struct CancelOnDrop(Option<Arc<CancelToken>>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            token.cancel();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_test_response(
    state: &ServerState,
    telemetry: &Arc<RequestTelemetry>,
    mut guard: DisconnectGuard,
    started_at: i64,
    provider: String,
    model: String,
    reasoning: String,
    protocol: TestProtocol,
    proxy_label: Option<String>,
    stream: bool,
    source: RequestSource,
    raw_request: Option<String>,
    outcome: TestOutcome,
) -> Value {
    let finished_at = logging::now_ms();
    let snapshot = telemetry.snapshot();
    // 手动模型测试通过即证明该账号当前可用，直接清除运行期熔断（不动限流/冷却）。
    if outcome.error.is_none() && !snapshot.account_id.is_empty() {
        state.upstream().clear_breaker(&snapshot.account_id);
    }
    let ttfb_ms = snapshot
        .first_content_at
        .or(snapshot.first_response_at)
        .or(snapshot.first_frame_at)
        .map(|at| (at - started_at).max(0));

    // 记账（进请求日志，报表侧按 is_test 排除）：与 /v1/* 用的是同一个
    // `record_entry`，于是测试的明细与真实请求逐字段同形
    let context = pipeline::RecordContext {
        stats: state.request_stats(),
        telemetry: telemetry.clone(),
        started_at,
        model: model.clone(),
        client_model: model.clone(),
        client_reasoning: reasoning,
        client_protocol: protocol.as_str().to_string(),
        status: outcome.status,
        raw_request,
        raw_response: outcome.raw_response,
        is_test: true,
        is_stream: stream,
        source: source.clone(),
    };
    pipeline::record_entry(&context, None);
    guard.complete();

    let mut response = json!({
        "success": outcome.error.is_none(),
        "status": outcome.status,
        "error": outcome.error,
        "reply": outcome.reply,
        "reasoning": outcome.reasoning_text,
        "provider": provider,
        "model": model,
        "protocol": protocol.as_str(),
        "proxy": proxy_label,
        "apiKeyId": source.api_key.id,
        "apiKeyName": source.api_key.name,
        "apiKeySource": source.api_key.source,
        // 实际承载的家与账号（选路结果，取自 telemetry 快照）：正常情况就是
        // 请求里点名的那两个，但「账号被删 / 被禁用」这类情况下转发层给出的
        // 结论与请求不同，如实回报比回显请求参数有用
        "account_id": snapshot.account_id,
        "account_name": snapshot.account_name,
        "upstream_model": snapshot.upstream_model,
        "upstream_reasoning": snapshot.upstream_reasoning,
        "duration_ms": finished_at - started_at,
        "ttfb_ms": ttfb_ms,
        "attempts": snapshot.attempts.max(1),
        "prompt_tokens": snapshot.prompt_tokens,
        "completion_tokens": snapshot.completion_tokens,
        "total_tokens": snapshot.total_tokens,
    });
    if !outcome.images.is_empty() {
        response["images"] = Value::Array(outcome.images);
    }
    response
}

fn encode_live_delta_frame(
    delta: StreamDeltaEvent,
    started_at: i64,
    first_delta_ms: &mut Option<i64>,
) -> Option<axum::body::Bytes> {
    if delta.content.is_empty() && delta.reasoning.is_empty() {
        return None;
    }
    let mut obj = json!({ "type": "delta" });
    if !delta.content.is_empty() {
        obj["content"] = Value::String(delta.content);
    }
    if !delta.reasoning.is_empty() {
        obj["reasoning"] = Value::String(delta.reasoning);
    }
    if first_delta_ms.is_none() {
        let elapsed = (logging::now_ms() - started_at).max(0);
        *first_delta_ms = Some(elapsed);
        obj["ttfb_ms"] = json!(elapsed);
    }
    Some(axum::body::Bytes::from(format!("data: {obj}\n\n")))
}

#[allow(clippy::too_many_arguments)]
fn run_live_stream_response(
    state: ServerState,
    telemetry: Arc<RequestTelemetry>,
    guard: DisconnectGuard,
    started_at: i64,
    provider: String,
    model: String,
    reasoning: String,
    account_id: String,
    protocol: TestProtocol,
    protocol_request: Value,
    request_body: Value,
    proxy_override: Option<ProxyOverride>,
    proxy_label: Option<String>,
    test_scope: KeyScope,
    timeout: Duration,
    stream: bool,
    source: RequestSource,
    raw_request: Option<String>,
) -> Response {
    let (sse_tx, sse_rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(64);
    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel::<StreamDeltaEvent>();
    let drop_cancel = CancelOnDrop(telemetry.cancel_token());

    tokio::spawn(async move {
        let forward_state = state.clone();
        let forward_telemetry = telemetry.clone();
        let forward_model = model.clone();
        let mut forward_task = tokio::spawn(async move {
            run_forward(
                &forward_state,
                &forward_telemetry,
                &account_id,
                protocol,
                &forward_model,
                &protocol_request,
                request_body,
                stream,
                proxy_override,
                test_scope,
                timeout,
                Some(delta_tx),
            )
            .await
        });

        let mut first_delta_ms: Option<i64> = None;
        let mut client_gone = false;
        let mut delta_closed = false;
        let outcome = loop {
            tokio::select! {
                res = &mut forward_task => {
                    break res.unwrap_or_else(|_| TestOutcome {
                        status: 500,
                        error: Some("模型测试任务异常中止".to_string()),
                        reply: String::new(),
                        reasoning_text: String::new(),
                        raw_response: None,
                        images: Vec::new(),
                    });
                }
                maybe_delta = delta_rx.recv(), if !client_gone && !delta_closed => {
                    match maybe_delta {
                        Some(delta) => {
                            if let Some(frame) = encode_live_delta_frame(delta, started_at, &mut first_delta_ms) {
                                if sse_tx.send(frame).await.is_err() {
                                    client_gone = true;
                                    if let Some(token) = telemetry.cancel_token() {
                                        token.cancel();
                                    }
                                }
                            }
                        }
                        None => {
                            delta_closed = true;
                        }
                    }
                }
            }
        };

        // 排空转发任务结束前最后入队的增量帧
        while !client_gone {
            match delta_rx.try_recv() {
                Ok(delta) => {
                    if let Some(frame) = encode_live_delta_frame(delta, started_at, &mut first_delta_ms) {
                        if sse_tx.send(frame).await.is_err() {
                            client_gone = true;
                        }
                    }
                }
                Err(_) => break,
            }
        }

        let result = finalize_test_response(
            &state,
            &telemetry,
            guard,
            started_at,
            provider,
            model,
            reasoning,
            protocol,
            proxy_label,
            stream,
            source,
            raw_request,
            outcome,
        );
        if !client_gone {
            let payload = json!({ "type": "done", "result": result });
            let _ = sse_tx
                .send(axum::body::Bytes::from(format!("data: {payload}\n\n")))
                .await;
        }
    });

    let body_stream = futures::stream::unfold(
        (sse_rx, drop_cancel),
        |(mut rx, mut cancel)| async move {
            match rx.recv().await {
                Some(chunk) => Some((Ok::<Bytes, std::convert::Infallible>(chunk), (rx, cancel))),
                None => {
                    cancel.0 = None;
                    None
                }
            }
        },
    );
    let mut response = Response::new(axum::body::Body::from_stream(body_stream));
    *response.status_mut() = axum::http::StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    response
}

/// 真正发一次：转发 + 把三路结果按所选协议收敛成 [`TestOutcome`]。
///
/// 流式与不流式的差别只在这里：转发层两种都接受，但**流式那一支必须由调用方
/// 把流读完**（否则 `ForwardOutcome::Stream` 一被丢掉，这条请求就没结果了）。
/// 读它用的是网关非流式模式下同一个聚合器（`aggregate_frame_stream`），
/// 聚合后再按所选协议（Chat Completions / Responses / Anthropic Messages）
/// 做回程转换与字段提取。
#[allow(clippy::too_many_arguments)]
async fn run_forward(
    state: &ServerState,
    telemetry: &Arc<RequestTelemetry>,
    account_id: &str,
    protocol: TestProtocol,
    model: &str,
    protocol_request: &Value,
    request_body: Value,
    stream: bool,
    proxy_override: Option<ProxyOverride>,
    test_scope: KeyScope,
    timeout: Duration,
    delta_tx: Option<tokio::sync::mpsc::UnboundedSender<StreamDeltaEvent>>,
) -> TestOutcome {
    let deadline = tokio::time::Instant::now() + timeout;
    let finalize_request = protocol.is_image().then(|| request_body.clone());
    let finalize_proxy = proxy_override.clone();
    let request = ForwardRequest {
        body: request_body,
        stream,
        // 不去重（见模块头）：并发测多个账号时，去重会让它们互相等待
        dedupe_key: String::new(),
        // 空头：测试不是某个客户端发来的，转发层也不该把面板的管理头透传给
        // 上游（适配器会读会话类头，见 `passthrough_session_headers`）
        client_headers: Default::default(),
        telemetry: telemetry.clone(),
        // 钉住这一家（同一个对外名可能挂在多家上，见模块头）
        allowed_providers: Some(test_scope),
        // 钉住这一个账号，且不顺延
        pinned_account: if account_id.is_empty() {
            None
        } else {
            Some(account_id.to_string())
        },
        // 未启用的行也要能测 —— 「先测通、再决定要不要启用」正是这颗按钮的用法。
        // 候选直接取上面钉住的那一家，生产的「模型已在网关中关闭」门禁不适用于
        // 测试（取舍见 `ForwardRequest::ignore_model_gate`）。
        ignore_model_gate: true,
        // 本次测试临时指定的出网代理 / 直连（None = 跟随账号自身配置）
        proxy_override,
    };
    let forward = async {
        match protocol {
            TestProtocol::ImagesGenerations => state.upstream().generate_images(request).await,
            TestProtocol::ImagesEdits => state.upstream().edit_images(request).await,
            TestProtocol::Embeddings => state.upstream().create_embeddings(request).await,
            TestProtocol::Tts => state.upstream().create_speech(request).await,
            TestProtocol::Transcription => state.upstream().create_transcription(request).await,
            TestProtocol::Rerank => state.upstream().create_rerank(request).await,
            TestProtocol::Decisions => {
                state
                    .upstream()
                    .create_decisions(
                        request,
                        crate::server::core::protocol::decisions::DecisionProtocol::Decisions,
                    )
                    .await
            }
            TestProtocol::SystemOne => {
                state
                    .upstream()
                    .create_decisions(
                        request,
                        crate::server::core::protocol::decisions::DecisionProtocol::SystemOne,
                    )
                    .await
            }
            _ => state.upstream().forward(request).await,
        }
    };
    let timeout_error = || {
        if let Some(token) = telemetry.cancel_token() {
            token.cancel();
        }
        let message = if protocol.is_image() {
            format!(
                "图片测试超时（{} 秒内未返回图片，上游可能已消耗额度）",
                timeout.as_secs()
            )
        } else {
            format!("测试超时（{} 秒内没拿到完整回答）", timeout.as_secs())
        };
        TestOutcome {
            status: 504,
            error: Some(message),
            reply: String::new(),
            reasoning_text: String::new(),
            raw_response: None,
            images: Vec::new(),
        }
    };
    // 总预算套在整段转发之外（含流式聚合与图片归一化）：测试是一次弹窗等待，必须有上界，
    // 否则一个卡住的上游会让弹窗一直转圈（见 TEST_TIMEOUT / IMAGE_TEST_TIMEOUT）
    match tokio::time::timeout_at(deadline, forward).await {
        Err(_elapsed) => timeout_error(),
        Ok(Err(error)) => TestOutcome {
            status: i64::from(error.status_code),
            error: Some(error.message),
            reply: String::new(),
            reasoning_text: String::new(),
            raw_response: None,
            images: Vec::new(),
        },
        Ok(Ok(ForwardOutcome::Native(_))) => TestOutcome {
            status: 502,
            error: Some("模型检查收到意外的原生协议响应".to_string()),
            reply: String::new(),
            reasoning_text: String::new(),
            raw_response: None,
            images: Vec::new(),
        },
        Ok(Ok(ForwardOutcome::Completion { body })) => {
            if let Some(operation) = protocol.image_operation() {
                let Some(ref image_request) = finalize_request else {
                    return TestOutcome {
                        status: 500,
                        error: Some("缺少图片测试请求体".to_string()),
                        reply: String::new(),
                        reasoning_text: String::new(),
                        raw_response: None,
                        images: Vec::new(),
                    };
                };
                let proxy_ref = finalize_proxy.as_ref();
                match tokio::time::timeout_at(
                    deadline,
                    model_test_images::finalize(
                        state,
                        operation,
                        image_request,
                        body,
                        telemetry,
                        proxy_ref,
                    ),
                )
                .await
                {
                    Err(_elapsed) => timeout_error(),
                    Ok(Err(error)) => TestOutcome {
                        status: i64::from(error.http_status().as_u16()),
                        error: Some(error.message),
                        reply: String::new(),
                        reasoning_text: String::new(),
                        raw_response: None,
                        images: Vec::new(),
                    },
                    Ok(Ok(done)) => TestOutcome {
                        status: 200,
                        error: None,
                        reply: done.reply,
                        reasoning_text: String::new(),
                        raw_response: done.raw_response,
                        images: done.images,
                    },
                }
            } else {
                translate_completion(protocol, model, protocol_request, 200, body)
            }
        }
        Ok(Ok(ForwardOutcome::Stream { status, stream: source })) => {
            if protocol.is_image() {
                return TestOutcome {
                    status: 502,
                    error: Some("插件错误地把图片响应当作对话流".to_string()),
                    reply: String::new(),
                    reasoning_text: String::new(),
                    raw_response: None,
                    images: Vec::new(),
                };
            }
            let status = i64::from(status);
            // `ForwardOutcome::Stream` 给的是 `Box<dyn Stream + Unpin>`，聚合器要
            // 的是 `BoxStream`（`Pin<Box<dyn Stream>>`）—— `boxed()` 这一步就是
            // 把这个 Unpin 的盒子换成 `'static` 的 Pin 盒子，元素类型不变
            use futures::StreamExt;
            match tokio::time::timeout_at(
                deadline,
                aggregate_frame_stream_with_delta(
                    source.boxed(),
                    telemetry.clone(),
                    FramePolicy::default(),
                    delta_tx,
                ),
            )
            .await
            {
                Err(_elapsed) => timeout_error(),
                Ok(Err(error)) => TestOutcome {
                    status: i64::from(error.status_code),
                    error: Some(error.message),
                    reply: String::new(),
                    reasoning_text: String::new(),
                    raw_response: None,
                    images: Vec::new(),
                },
                Ok(Ok(aggregated)) => {
                    translate_completion(protocol, model, protocol_request, status, aggregated.body)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::allows_restricted_model_test;

    #[test]
    fn restricted_key_requires_admin_session_for_model_test_when_panel_auth_enabled() {
        assert!(!allows_restricted_model_test(true, false, true));
        assert!(allows_restricted_model_test(true, true, true));
        assert!(allows_restricted_model_test(true, false, false));
        assert!(allows_restricted_model_test(false, false, true));
    }
}