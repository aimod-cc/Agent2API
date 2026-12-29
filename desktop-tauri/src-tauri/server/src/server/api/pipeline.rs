//! 对话链路的公共管道：模型解析、请求记账、响应构造、调试落盘。
//!
//! ── 为什么需要这个模块 ──────────────────────────────────────
//! 网关对外提供三条对话入口（`/v1/chat/completions`、`/v1/responses`、
//! `/v1/messages`），它们的**差异只在协议翻译**上，其余三件事完全相同：
//!   1. 模型解析（默认模型回落 → 映射别名 → 禁用/存在性校验）
//!   2. 请求记账（每个用户请求恰好一条明细，流式也要覆盖到最后字节）
//!   3. 响应构造（JSON / SSE 的头与状态码）
//! 这三件事从 `api/chat.rs` 抽到这里，三条入口共用一份 —— 否则任何一处
// 口径调整（比如记账字段、默认模型回落顺序）都要在三个文件里各改一遍，
// 迟早会漂移成三套不一致的行为。
//!
//! ── 与 `api/chat.rs` 的关系 ─────────────────────────────────
//! `chat.rs` 仍是对外入口（`/v1/chat/completions` 的 handler），它现在从本模块
//! 取公共件；`api/protocol.rs` 里的两个新入口同理。**本模块不认识任何具体
//! 协议**（不看 messages / input / content），协议差异一律留在各 handler 里。
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：零 unwrap/expect/panic。

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::Value;

use crate::server::config;
use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::providers::catalog::{
    advertised_manifest_contains, default_model_catalog, default_model_usable,
    has_available_providers, model_blocked_everywhere, suggest_advertised,
};
use crate::server::core::upstream::usage::{RequestTelemetry, TelemetrySnapshot};
use crate::server::errors::GatewayError;
use crate::server::logging;
use crate::server::request_stats::{RequestStats, RunningProgress, MAX_MODEL_CHARS};
use crate::server::ServerState;

mod raw;
pub(super) mod catpaw_output;
pub use raw::{capture_raw_body, capture_raw_json, raw_body_text};
use raw::RawCapture;

/// 调试落盘的目录名与文件名（Node 版 `join(CONFIG_DIR, 'debug', ...)`）
const DEBUG_DIR: &str = "debug";
const DEBUG_REQUEST_FILE: &str = "last-request.json";
const DEBUG_META_FILE: &str = "last-request.meta.txt";

/// 非调试请求的错误摘要上限；调试请求保留完整错误。
pub(super) const ERROR_SUMMARY_CHARS: usize = 200;

/// 客户端中断 / 服务退出导致响应流被提前丢弃时的错误摘要。
///
/// HTTP 状态早就发出去了（2xx），明细里只能靠这条文案解释「为什么没有 token」。
pub const STREAM_ABORTED: &str = "响应流未完整下发（客户端中断或服务退出）";

/// 一条「本协议收尾帧」的字节特征（见 [`RecordingStream`] 的说明）。
///
/// 由**调用方**按自己那条协议给出（三条入口各知道自己发什么收尾），本模块
/// 只当字节比对，不认识任何协议 —— 这是 `api::pipeline` 的既定边界
/// （见模块头：「本模块不认识任何具体协议」）。
///
/// 匹配串**必须带帧尾**（至少一个真换行）：收尾帧在线上是完整的一帧
/// （`data:[DONE]\n` / `event: response.completed\n`），带上 `\n` 才不会误命中正文里
/// 出现的同名字符串 —— 模型完全可以吐出一段包含 `data: [DONE]` 的文字，那种命中会让
/// 一次**真的**中断被记成成功。一个真换行就够这个精度：JSON 字符串里的换行必须转义
/// （`\n` 在字节上是反斜杠加 n），SSE 的 `data:` 字段也不允许内嵌裸换行，所以
/// 「特征串紧跟一个真换行」只可能出现在帧边界上。这个精度是刻意的：宁可少认
/// （退化成改前的行为，只是多一条摘要），也不能把真实中断洗成成功。
pub type TerminalFrames = &'static [&'static [u8]];

/// SSE 收尾帧的字节特征表（三条入口各取自己那几条）。
///
/// 单独定义在这几个常量里而不是散在调用点：它们与各状态机的产出是**成对**
/// 的事实，写在一起才能一眼看出「谁跟谁对得上」。
pub mod terminal {
    /// Chat Completions：`data:[DONE]`，冒号后可省空格、行尾可为 LF / CRLF。
    ///
    /// ── 为什么是四条而不是原来那一条 ────────────────────────
    /// 生产实测（2026-10-02，`requests`×`request_raw` 联表，取正文没撞采集上限的
    /// 383 条「响应流未完整下发」行）：**381 条的响应正文里本来就有 DONE 帧**，
    /// 只是写的是 `data:[DONE]\n\n` —— 冒号后面**没有那个空格**。原表只收
    /// `data: [DONE]\n\n`，于是走**字节透传**的 CodeArts（1176 条，占全部中断行的
    /// 98%）每一次按帧收尾都被记成中断，再被「失败清零 token」的归一连带抹掉用量。
    /// 经 `ReasoningCoalescer`（`upstream::sse`）的路径由我们自己重写那帧，所以带着
    /// 空格、一直是命中的 —— 这也解释了为什么这个 bug 只在这一家身上成规模地出现。
    ///
    /// SSE 规范里冒号后的**那一个**空格是可选的（解析时剥掉至多一个），所以匹配侧
    /// 必须两种写法都认，而不是要求上游照我们的写法发。`\r\n` 同一取向：多一种行尾
    /// 只是多一条特征串，少一种就又是一批假中断。
    ///
    /// 帧尾只要求**一个**换行（改前要两个）：多的那个空行不是帧的一部分，
    /// 「DONE 之后没有空行」的真收尾会被它漏掉，而它换来的精度是零（见
    /// [`super::TerminalFrames`] 的说明：裸换行只可能出现在帧边界）。
    pub const CHAT: super::TerminalFrames = &[
        b"data: [DONE]\n",
        b"data:[DONE]\n",
        b"data: [DONE]\r\n",
        b"data:[DONE]\r\n",
    ];
    /// Responses：正常收尾 `response.completed`，失败收尾 `response.failed`
    pub const RESPONSES: super::TerminalFrames = &[
        b"event: response.completed\n", b"event: response.completed\r\n",
        b"event:response.completed\n", b"event:response.completed\r\n",
        b"event: response.failed\n", b"event: response.failed\r\n",
        b"event:response.failed\n", b"event:response.failed\r\n",
        b"event: response.incomplete\n", b"event: response.incomplete\r\n",
        b"event:response.incomplete\n", b"event:response.incomplete\r\n",
        b"event: error\n", b"event: error\r\n", b"event:error\n", b"event:error\r\n",
    ];
    pub const ANTHROPIC: super::TerminalFrames = &[
        b"event: message_stop\n", b"event: message_stop\r\n",
        b"event:message_stop\n", b"event:message_stop\r\n",
        b"event: error\n", b"event: error\r\n", b"event:error\n", b"event:error\r\n",
    ];
    /// Gemini SSE 没有独立哨兵行，且尾随 usageMetadata 可能在 finishReason 之后到达，按 EOF 正常收尾。
    pub const GEMINI: super::TerminalFrames = &[];
}

// ─── 模型解析 ───────────────────────────────────────────────

/// 解析并落地请求体里的模型名，返回**实际使用**的模型。
///
/// 顺序（与改造前的 `/v1/chat/completions` 逐条一致）：
///   ① 未指定 → 默认模型回落链（config 的 defaultModel → 目录 isDefault → 目录首项）
///   ② 路由全链（原生 + 映射）全关闭 → 404（`model_not_found`）
///   ③ **广告视图里没有** → 404（带相近模型提示，`model_not_found`）
///
/// 点名的名字超过 `MAX_MODEL_CHARS` 个字符时在 ① 之前直接 400：后面的每一步都要拿
/// 这个名字去查表，相近模型提示还是 O(n·m) 的编辑距离，而名字可以任意长（网关面
/// 关了 `DefaultBodyLimit`）。真实模型 id 一般几十个字符，碰不到这条。
///
/// ── ② 与 ③ 的状态码为什么是 404（本轮修正）────────────────────
/// 这两个判定的语义都是「这个模型对你（下游）不存在」：② 是网关主动关闭、
/// ③ 是目录里压根没有。改造前用 400 表达「请求有问题」，但 OpenAI 兼容协议
/// 对「模型不存在」的约定是 **404 + code=model_not_found**（OmniProxy 的
/// `fail(res, ..., 404, 'model_not_found')` 同一形态，客户端据此识别并刷新
/// 模型列表）。改用 404 还消除了一个不一致：R9 白名单那条原本就是 404，
/// 同一个 code 下的三条路径现在状态码也一致了。
///
/// ── ③ 为什么以广告视图为准（「列表里没有就拒绝」）──────────────
/// 客户端手里的模型清单来自 `/v1/models`；点一个那里没有的名字，应当立刻
/// 404，而不是转给上游换回一个与真实原因无关的上游报错。收窄掉的模型
/// （Cline 按账号额度池收窄、没有可用账号的家、被关闭的）因此**不再
/// 可点名调用** —— 校验口径与广告口径就此统一，不存在「列表里看不到却能调通」
/// 的中间态。判定见 `catalog::advertised_manifest_contains`。
///
/// 两处**例外**（都不做这层判定，交给转发层给更准确的错误）：
///   - 客户端**没点名**（走 ① 注入的默认模型）：默认值是网关自己挑的，
///     不该被自己的广告视图否掉；
///   - **一家可用提供商都没有**（没加账号）：此时广告视图必然为空，
///     一律报「模型不存在」会盖掉「没有可用账号，无账号可转发」这条
///     可操作的提示。同一条例外对下面的白名单判定也生效（理由见那里）。
///
/// ── 映射为什么不再在这里改写（照抄 OmniProxy 的候选语义）──────
/// 改造前的映射是「请求名命中 alias → payload 整体改写成 target」：请求名
/// 与上游 id 同名时，改写会**遮蔽**那个同名的上游模型（它的原生路由收不到
/// 流量），所以旧版干脆禁止同名。映射语义重做后（同名允许、同名校多提供商
/// 主备），改写下沉到**发送侧按家进行**（`payload::send_body` →
/// `catalog::wire_target_for_provider`）：请求名全程保持客户端原值，原生承载
/// 家收到本名、映射家收到各自的 target —— 候选链的展开在
/// `providers::router::route_for_forward`。
///
/// `payload` 会被就地改写（仅填默认模型）：后续转发与记账都用一致的请求名，
/// 而客户端原始 body 的去重键在调用方算（见各 handler）。
///
/// ── `scope`：网关 Key 的可用模型白名单（R9）────────────────────
/// `None` 只表示不限制白名单；调用方必须先完成 Key 鉴权。
/// 有 scope 时在**这里**判，而不是留到转发层：模型白名单的语义是
/// 「这个模型对你这把 Key 不存在」，所以拒绝形态与「模型不在目录里」逐字相同
/// （404 + `model_not_found`，照抄 OmniProxy 的
/// `if (!keyAllowsModel(...)) return fail(res, \`模型 '${publicModel}' 不可用\`, 404, 'model_not_found')`）——
/// 连「存在性」都不该向下游暴露：能列出却打不通，是比 404 更难解释的一种。
///
/// 默认模型回落也必须收窄到 Key 的模型白名单；权限检查不因缺少账号而跳过。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolveKind {
    Chat,
    Image,
    Embedding,
    Rerank,
    Decision,
    Speech,
    Transcription,
}

impl ResolveKind {
    fn routing_group<'a>(
        self,
        profiles: &'a config::RoutingProfiles,
        model: &str,
    ) -> Option<&'a config::RoutingGroup> {
        match self {
            Self::Chat => {
                // 开启供应商前缀路由且请求命中已知供应商前缀时，仅允许精确匹配路由组入口，
                // 避免被其他路由组宽泛的前缀/后缀/包含规则劫持。
                if crate::server::core::providers::catalog::split_provider_prefixed_model(model).is_some() {
                    profiles.group_for_exact_model(model)
                } else {
                    profiles.group_for_model(model)
                }
            }
            Self::Image
            | Self::Embedding
            | Self::Rerank
            | Self::Decision
            | Self::Speech
            | Self::Transcription => {
                profiles.group_for_exact_model(model)
            }
        }
    }
}

pub fn resolve_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Chat)
}

pub fn resolve_image_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Image)
}

pub fn resolve_embedding_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Embedding)
}

pub fn resolve_speech_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Speech)
}

pub fn resolve_transcription_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Transcription)
}

pub fn resolve_rerank_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Rerank)
}

pub fn resolve_decision_model(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
) -> Result<String, GatewayError> {
    resolve_model_for(state, payload, scope, ResolveKind::Decision)
}

fn resolve_model_for(
    state: &ServerState,
    payload: &mut Value,
    scope: Option<&KeyScope>,
    kind: ResolveKind,
) -> Result<String, GatewayError> {
    if let Some(object) = payload.as_object_mut() {
        object.remove(crate::server::core::compact_routing::ROUTE_FIELD);
        object.remove("_wb_route_group_id");
        object.remove("_wb_route_continue");
    }
    let requested = model_field_text(payload);
    if requested.chars().nth(MAX_MODEL_CHARS).is_some() {
        // 文案不回显名字：这条摘要会原样进请求日志的 error 列，也会回给客户端
        return Err(GatewayError::bad_request(format!(
            "模型名过长：最多 {MAX_MODEL_CHARS} 个字符"
        )));
    }
    // 客户端是否**点名**了模型：默认值注入后这个事实就丢了，先记下来
    let client_named = !requested.is_empty();
    if !client_named {
        if kind == ResolveKind::Embedding {
            return Err(GatewayError::bad_request("嵌入请求必须指定 model"));
        }
        if kind == ResolveKind::Rerank {
            return Err(GatewayError::bad_request("重排请求必须指定 model"));
        }
        if kind == ResolveKind::Decision {
            return Err(GatewayError::bad_request("决策请求必须指定 model"));
        }
        if kind == ResolveKind::Speech {
            return Err(GatewayError::bad_request("语音合成请求必须指定 model"));
        }
        if kind == ResolveKind::Transcription {
            return Err(GatewayError::bad_request("语音转写请求必须指定 model"));
        }
        // 客户端没点名 → 网关默认。三级回落链的候选集合走
        // `default_model_catalog()`（按「认不认默认模型概念」收窄后的聚合清单）：
        // 一家都不认时不注入 model，按「未指定」处理（让上游用它自己的默认）
        let snapshot = config::current();
        let default_model = snapshot.default_model();
        // 白名单收窄：不限制时 `allowed` 恒真，等价于原逻辑（零行为差异）
        let allowed = |name: &str| key_scope::allows_model_or_group(scope, name);
        let models = default_model_catalog();
        let fallback = if (kind.routing_group(&config::routing_profiles(), default_model).is_some() || default_model_usable(default_model)) && allowed(default_model) {
            Some(default_model.to_string())
        } else {
            models
                .iter()
                .find(|model| {
                    model.get("isDefault").map(value_is_truthy).unwrap_or(false)
                        && model
                            .get("id")
                            .map(crate::server::core::models::shape_value_text)
                            .map(|id| allowed(&id))
                            .unwrap_or(false)
                })
                .or_else(|| {
                    models.iter().find(|model| {
                        model
                            .get("id")
                            .map(crate::server::core::models::shape_value_text)
                            .map(|id| allowed(&id))
                            .unwrap_or(false)
                    })
                })
                .and_then(|model| model.get("id"))
                .filter(|id| !id.is_null())
                .map(|id| match id {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .or_else(|| {
                    config::routing_profiles()
                        .groups
                        .values()
                        .find(|group| key_scope::allows_routing_group(scope, &group.id, &group.model))
                        .map(|group| group.model.clone())
                })
        };
        if let Some(fallback) = fallback {
            if let Some(object) = payload.as_object_mut() {
                object.insert("model".to_string(), Value::String(fallback));
            }
        } else if scope.is_some_and(KeyScope::restricts_model_entries) {
            // 这条 Key 限制了模型或绑定了路由组、而目录里**没有一个是它被授权的**：
            // 继续往下走只会让上游拿它自己的默认模型去回答（白名单形同虚设），
            // 所以在这里就明确拒绝。文案指向该去改什么（管理页那两处）。
            return Err(GatewayError::bad_request(
                "这把网关 Key 的绑定路由组或可用模型列表里没有任何当前可用的模型：请到「网关 Key」页检查它的访问范围",
            )
            .with_code("model_not_found"));
        }
    }
    let mut requested_model = model_field_text(payload);
    // 空路由也是已登记入口；权限照常检查，具体不可用原因交给组内选路报告。
    if let Some(group) = kind.routing_group(&config::routing_profiles(), &requested_model) {
        if !key_scope::allows_routing_group(scope, &group.id, &requested_model) {
            return Err(GatewayError::with_status(404, "此路由组不在网关 Key 的允许访问范围内").with_code("model_not_found"));
        }
        if kind == ResolveKind::Image { return Err(GatewayError::bad_request("对话路由组不能用于图片生成")); }
        if kind == ResolveKind::Embedding { return Err(GatewayError::bad_request("对话路由组不能用于嵌入向量请求")); }
        if kind == ResolveKind::Rerank { return Err(GatewayError::bad_request("对话路由组不能用于重排请求")); }
        if kind == ResolveKind::Decision { return Err(GatewayError::bad_request("对话路由组不能用于决策评估请求")); }
        if kind == ResolveKind::Speech { return Err(GatewayError::bad_request("对话路由组不能用于语音合成请求")); }
        if kind == ResolveKind::Transcription { return Err(GatewayError::bad_request("对话路由组不能用于语音转写请求")); }
        if let Some(object) = payload.as_object_mut() {
            object.insert("model".into(), group.model.clone().into());
            object.insert("_wb_route_group_id".into(), group.id.clone().into());
        }
        config::remember_request_model(&group.model);
        return Ok(group.model.clone());
    }
    if kind == ResolveKind::Chat {
        if let Some(alias) = crate::server::core::trae_model_ids::legacy_model_alias(&requested_model) {
            if let Some(object) = payload.as_object_mut() {
                object.insert("model".into(), Value::String(alias.clone()));
            }
            requested_model = alias;
        }
    }
    // 按提供商区分启停后，404 判定是「路由全链（原生 + 映射）都不可用」
    if !requested_model.is_empty() && model_blocked_everywhere(&requested_model) {
        return Err(GatewayError::with_status(404, format!(
            "模型已在网关中关闭: {requested_model}。完整列表见 GET /v1/models"
        ))
        .with_code("model_not_found"));
    }
    // ③ 广告视图里没有 → 400（「列表里没有就拒绝」；例外见函数头说明）
    if client_named && !requested_model.is_empty() {
        // 例外：**一家可用提供商都没有**（没加账号）时跳过本判定 —— 广告视图
        // 必然为空，一律报「模型不存在」会盖掉「没有可用账号，无账号可转发」
        // 这条更可操作的提示（见函数头两条例外的第二条例）。
        // ── 这里的 active 用**未按 Key 收窄**的那一份（刻意）───────────
        // `/v1/models` 按 Key 的提供商白名单收窄后再广告（见
        // `catalog::models_response`），这里却用全量：两者的差异正好构成
        // 「模型存在、但这把 Key 不允许任何承载它的家」这一种情形。
        // 那种情形**必须由转发层拒**（`provider_loop::forward_with_providers`
        // 的可用提供商分支），因为只有它手里有候选链、能说清「提供它的家都被
        // 你这把 Key 挡了」；在这里按全量放行、到转发层给准确文案，
        // 比在这里用收窄后的视图报一句笼统的「模型不存在」对用户有用得多
        //（后者会让人去查模型管理页的启停，而真正要改的是 Key 的可用提供商）。
        if has_available_providers(state.store())
            && !advertised_manifest_contains(state.store(), &requested_model)
        {
            let hint = suggest_advertised(state.store(), &requested_model, 5);
            let message = format!(
                "模型不存在: {requested_model}{}。完整列表见 GET /v1/models",
                if hint.is_empty() {
                    String::new()
                } else {
                    format!("（目录里相近的模型: {}）", hint.join("、"))
                },
            );
            return Err(GatewayError::with_status(404, message).with_code("model_not_found"));
        }
    }
    let model_allowed = if let Some((target_provider, inner_model)) =
        crate::server::core::providers::catalog::split_provider_prefixed_model(&requested_model)
    {
        let label = crate::server::core::providers::label_of(&target_provider);
        let suffix = label.trim();
        let canonical_suffix = format!("{inner_model}/{suffix}");
        let legacy_prefix = format!("{suffix}/{inner_model}");
        let id_suffix = format!("{inner_model}/{target_provider}");
        let id_prefix = format!("{target_provider}/{inner_model}");
        key_scope::allows_model_equivalents(
            scope,
            &[&requested_model, &canonical_suffix, &legacy_prefix, &id_suffix, &id_prefix],
        )
    } else {
        key_scope::allows_model(scope, &requested_model)
    };
    if !requested_model.is_empty() && !model_allowed {
        let message = if scope.is_some_and(KeyScope::restricts_routing_groups) {
            format!("模型 '{requested_model}' 不可用：不在这把网关 Key 的允许访问范围内")
        } else {
            format!("模型 '{requested_model}' 不可用：已被这把网关 Key 的模型名单限制")
        };
        return Err(GatewayError::with_status(404, message).with_code("model_not_found"));
    }
    if !requested_model.is_empty() {
        let providers = crate::server::core::providers::catalog::forwarding_providers(&requested_model);
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::images::provider_model_is_image(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是图片生成模型，请使用 POST /v1/images/generations"
            ))
            .with_code("image_generation_required"));
        }
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是嵌入模型，请使用 POST /v1/embeddings"
            ))
            .with_code("embedding_endpoint_required"));
        }
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::rerank::provider_model_is_rerank(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是重排模型，请使用 POST /v1/rerank"
            ))
            .with_code("rerank_endpoint_required"));
        }
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::decisions::provider_model_is_decision(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是决策模型，请使用 POST /v1/decisions 或 POST /v1/systemone"
            ))
            .with_code("decision_endpoint_required"));
        }
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::speech::provider_model_is_speech(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是语音合成模型，请使用 POST /v1/audio/speech"
            ))
            .with_code("tts_endpoint_required"));
        }
        if kind == ResolveKind::Chat
            && !providers.is_empty()
            && providers.iter().all(|provider| {
                crate::server::core::providers::transcription::provider_model_is_transcription(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 是语音转写模型，请使用 POST /v1/audio/transcriptions"
            ))
            .with_code("transcription_endpoint_required"));
        }
        if kind == ResolveKind::Speech
            && !providers.is_empty()
            && !providers.iter().any(|provider| {
                crate::server::core::providers::speech::provider_model_is_speech(provider, &requested_model)
            })
        {
            let message = if providers.iter().all(|provider| {
                crate::server::core::providers::images::provider_model_is_image(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是图片模型，请使用 POST /v1/images/generations 或 POST /v1/images/edits")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是嵌入模型，请使用 POST /v1/embeddings")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::rerank::provider_model_is_rerank(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是重排模型，请使用 POST /v1/rerank")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::transcription::provider_model_is_transcription(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是语音转写模型，请使用 POST /v1/audio/transcriptions")
            } else {
                format!("模型 '{requested_model}' 不是语音合成模型，请使用对话接口或在模型管理中将其协议调整为 Speech")
            };
            return Err(GatewayError::bad_request(message).with_code("tts_not_supported"));
        }
        if kind == ResolveKind::Transcription
            && !providers.is_empty()
            && !providers.iter().any(|provider| {
                crate::server::core::providers::transcription::provider_model_is_transcription(provider, &requested_model)
            })
        {
            let message = if providers.iter().all(|provider| {
                crate::server::core::providers::images::provider_model_is_image(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是图片模型，请使用 POST /v1/images/generations 或 POST /v1/images/edits")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是嵌入模型，请使用 POST /v1/embeddings")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::rerank::provider_model_is_rerank(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是重排模型，请使用 POST /v1/rerank")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::speech::provider_model_is_speech(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是语音合成模型，请使用 POST /v1/audio/speech")
            } else {
                format!("模型 '{requested_model}' 不是语音转写模型，请使用对话接口或在模型管理中将其协议调整为 Transcription")
            };
            return Err(GatewayError::bad_request(message).with_code("transcription_not_supported"));
        }
        if kind == ResolveKind::Embedding
            && !providers.is_empty()
            && !providers.iter().any(|provider| {
                crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &requested_model)
            })
        {
            let message = if providers.iter().all(|provider| {
                crate::server::core::providers::rerank::provider_model_is_rerank(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是重排模型，请使用 POST /v1/rerank")
            } else if providers.iter().all(|provider| {
                crate::server::core::providers::decisions::provider_model_is_decision(provider, &requested_model)
            }) {
                format!("模型 '{requested_model}' 是决策模型，请使用 POST /v1/decisions 或 POST /v1/systemone")
            } else {
                format!("模型 '{requested_model}' 不是嵌入模型，请使用对话接口或选择嵌入模型")
            };
            return Err(GatewayError::bad_request(message).with_code("embedding_not_supported"));
        }
        if kind == ResolveKind::Rerank
            && !providers.is_empty()
            && !providers.iter().any(|provider| {
                crate::server::core::providers::rerank::provider_model_is_rerank(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 不是重排模型，请使用对应协议接口或在模型管理中调整请求协议"
            ))
            .with_code("rerank_not_supported"));
        }
        if kind == ResolveKind::Decision
            && !providers.is_empty()
            && !providers.iter().any(|provider| {
                crate::server::core::providers::decisions::provider_model_is_decision(provider, &requested_model)
            })
        {
            return Err(GatewayError::bad_request(format!(
                "模型 '{requested_model}' 不是决策模型，请使用对应协议接口或在模型管理中将其协议调整为 Decisions 或 System One"
            ))
            .with_code("decision_not_supported"));
        }
    }
    // 记录本次实际用的模型（默认值已填充完毕），供账号页筛选默认选中
    if !requested_model.is_empty() && kind == ResolveKind::Chat {
        config::remember_request_model(&requested_model);
    }
    Ok(requested_model)
}

/// 请求体里的 model → 供校验/记录用的文本。
///
/// 复刻 Node 的取值链：`if (!body.model)` 先做真值判定（null/""/0/false 都算
/// 未指定），真值再交给目录查（`get()` 内部是 `String(id).toLowerCase()`），
/// 所以数字/对象这类非字符串值也会被字符串化后参与比对 —— 本函数做的就是
/// 那个字符串化，且**不改动 payload 里的原值**。
pub fn model_field_text(payload: &Value) -> String {
    let Some(value) = payload.get("model") else {
        return String::new();
    };
    if !value_is_truthy(value) {
        return String::new();
    }
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 下游请求体里客户端显式指定的思考等级（请求日志「下游等级」；空串 = 没指定）。
///
/// 与 [`model_field_text`] 同一采集时机（入口 handler 在解析出 payload 后取一次，
/// 随 [`RecordContext`] 一路带到记账点）。读取器是
/// `model_rules::reasoning::read_client_level` —— 那是**两家的并集链、只服务
/// 显示**：转发时「客户端指定了没有」由各家适配器自己的 resolver 判，两边
/// 口径的差异（CatPaw 空串会 400、Qoder 链到第一个键为止）不影响这里要显示
/// 的意图值。注意 payload 传入前可能已被 [`resolve_model`] 就地改写 —— 但它只
/// 动 `model` 字段，等级键不受影响，前后取值一致。
pub fn client_reasoning_of(payload: &Value) -> String {
    crate::server::core::model_rules::read_client_level(payload).unwrap_or_default()
}

/// JS 真值判定（`Boolean(x)`）
pub fn value_is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|item| item != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 从请求头取 User-Agent（日志用；缺失给 `-`）
pub fn user_agent_of(headers: &axum::http::HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-")
        .to_string()
}

pub fn request_source(
    headers: &axum::http::HeaderMap,
    identity: Option<axum::extract::Extension<crate::server::request_stats::ApiKeyIdentity>>,
    client_ip: Option<axum::extract::Extension<crate::server::request_stats::RequestClientIp>>,
) -> crate::server::request_stats::RequestSource {
    request_source_at(headers, "", identity, client_ip)
}

pub fn request_source_at(
    headers: &axum::http::HeaderMap,
    endpoint: &str,
    identity: Option<axum::extract::Extension<crate::server::request_stats::ApiKeyIdentity>>,
    client_ip: Option<axum::extract::Extension<crate::server::request_stats::RequestClientIp>>,
) -> crate::server::request_stats::RequestSource {
    let behavior_client = crate::server::core::client::classify(
        headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or(""),
    );
    let snapshot = crate::server::config::client_identification::current();
    let defaults = crate::server::core::client::ClientSettings::default();
    let (client, evidence) = crate::server::core::client::identify(
        crate::server::core::client::ClientEvidence::capture(headers).with_endpoint(endpoint),
        snapshot.settings.as_ref().unwrap_or(&defaults),
    );
    crate::server::request_stats::RequestSource {
        client,
        client_ip: client_ip.map(|axum::extract::Extension(ip)| ip.0).unwrap_or_default(),
        api_key: identity.map(|axum::extract::Extension(identity)| identity).unwrap_or_default(),
        evidence: Some(evidence),
        behavior_client,
    }
}

// ─── 请求记账（请求统计的唯一写入点）────────────────────────

/// 一条请求的收尾上下文：流式分支要把它交给响应流，等流真的结束时再记账。
///
/// 为什么字段是「值」而不是引用：`RecordContext` 会被移进响应流，
/// 而响应流是 `'static`（它要活得比 handler 的栈帧久）。
pub struct RecordContext {
    /// 统计存储句柄（`Arc` 克隆，与 ServerState 里那份是同一实例）
    pub stats: Arc<RequestStats>,
    /// usage / 尝试次数旁路槽
    pub telemetry: Arc<RequestTelemetry>,
    /// 请求开始时刻（毫秒 Unix 时间戳）
    pub started_at: i64,
    /// **请求侧解析**的模型（默认模型回落、目录兜底都已生效；映射**不改写**
    /// 它 —— 客户端点名映射别名时就是别名本身，见 `resolve_model` 的说明）。
    /// 请求日志的主列显示它；报表按模型聚合**不**用它（映射别名会被当成
    /// 独立模型），统计键是明细里的 `upstream_model`（空回落本字段，
    /// 见 `fold_into_daily` 的 `model_stat_key`）。
    pub model: String,
    /// **下游请求的**模型名（客户端请求体里的原值，映射 / 默认注入生效前；
    /// 客户端没点名时为空串）。请求日志用它和上游名（telemetry 的
    /// `upstream_model`）分两行展示「请求的什么 → 转发的什么」。
    pub client_model: String,
    /// **下游请求体里**客户端显式指定的思考等级（`max` 等；空串 = 没指定）。
    /// 请求日志给下游模型名带 `(等级)` 后缀；与上游侧的
    /// `snapshot.upstream_reasoning` 分开记 —— 「客户端要的档位」与「实际发出的
    /// 档位」是两个读数（客户端没指定时映射绑定可补一个，承载家也可能归并）。
    /// 采集时机与 [`Self::client_model`] 相同（入口解析出 payload 后取一次）。
    pub client_reasoning: String,
    /// **下游请求使用的协议**（`chat_completions` / `responses` / `anthropic` / `images`）。
    pub client_protocol: String,
    /// 下发给客户端的 HTTP 状态码
    pub status: i64,
    /// **下游原始请求体文本**（`request_raw` 表的请求侧；完整保存，None = 未采集）。
    pub raw_request: Option<String>,
    /// **完整响应正文文本**（`request_raw` 表的响应侧）。
    /// 非流式由入口填入，流式在结束时从采集缓冲定稿。
    pub raw_response: Option<String>,
    /// 这条请求是不是**模型测试**发起的（默认 false，见
    /// `request_stats::RequestEntry::is_test`）。
    ///
    /// 只有 `api::model_test` 传 true：测试与真实请求走同一条转发链路、明细
    /// 同形，唯一的分野就是「谁发起的」—— 存档时要能把它标出来（报表排除、
    /// 请求日志标记）。
    pub is_test: bool,
    /// 客户端请求是否为流式响应（非流式不计算生成速度；`RecordingStream` 构造时强制置为 true）。
    pub is_stream: bool,
    /// 入口采集的统计分类、识别依据与已鉴权的 Key 身份。
    pub source: crate::server::request_stats::RequestSource,
}

/// 转发前就失败（body 非法 / 缺字段 / 模型不在目录）时的记账。
///
/// 这些请求**一次都没往上游发**，所以 attempts 记 0 会被存储层夹成 1
/// （契约是「含首次、恒 ≥1」）。用 1 表示「至少被处理过一次」，
/// 这与「上游被打了 N 次」在报表里是两回事，报表侧靠 status 与 error 区分。
///
/// 为什么这几条也要记：`model_not_found` 是客户端配置错误最常见的形态，
/// 不记的话用户在报表里看不到「请求全在失败」，只会以为统计漏了。
///
/// `client` 由调用方从请求头判好带入（`core::client::classify`）：早失败
/// 恰恰最需要知道「是谁发来的」（客户端配错模型就是典型场景）；拿不到
/// headers 的路径传空串（见 `RequestEntry::client`）。
pub fn record_early_failure(
    state: &ServerState,
    started_at: i64,
    model: &str,
    client_reasoning: &str,
    client_protocol: &str,
    source: &crate::server::request_stats::RequestSource,
    error: &GatewayError,
) {
    let context = RecordContext {
        stats: state.request_stats(),
        telemetry: Arc::new(RequestTelemetry::new()),
        started_at,
        client_model: model.to_string(),
        client_reasoning: client_reasoning.to_string(),
        client_protocol: client_protocol.to_string(),
        model: model.to_string(),
        // 与 `payload_response` 同一口径：非法状态码会被归一成 500
        status: i64::from(error.http_status().as_u16()),
        // 转发前就失败：没有 id（telemetry 是空的）、也没有任何原始报文 ——
        // 请求侧的正文可能解析都没解析成功，存半截没有意义
        raw_request: None,
        raw_response: None,
        is_test: source.is_internal(),
        is_stream: false,
        source: source.clone(),
    };
    record_entry(&context, Some(error.message.clone()));
}

/// 状态变化只提交内存快照，后台每秒最多回写一次；终态不经过限频队列。
pub fn live_row_sink(
    stats: Arc<RequestStats>,
    id: String,
    started_at: i64,
) -> impl Fn(&TelemetrySnapshot) + Send + Sync {
    let live = super::live_progress::sink(stats, id);
    // 只有路由快照版本实际递增（首次选路、真实选路替换占位、换号重选或改写挂载）时才随进度携带完整 route，
    // 其余在途回写只更新轻量字段，避免每秒反复序列化写入大块 route JSON。
    let last_route_revision = std::sync::atomic::AtomicU64::new(0);
    move |snapshot| {
        let include_route = snapshot.route.is_some()
            && last_route_revision.swap(snapshot.route_revision, std::sync::atomic::Ordering::Relaxed)
                != snapshot.route_revision;
        live(running_progress(snapshot, started_at, include_route), snapshot.route_revision)
    }
}

pub(super) fn running_progress(
    snapshot: &TelemetrySnapshot,
    started_at: i64,
    include_route: bool,
) -> RunningProgress {
    RunningProgress {
        provider: snapshot.provider.clone().unwrap_or_default(),
        account_id: snapshot.account_id.clone(),
        account_name: snapshot.account_name.clone(),
        upstream_model: snapshot.upstream_model.clone(),
        upstream_reasoning: snapshot.upstream_reasoning.clone(),
        upstream_protocol: snapshot.upstream_protocol.clone(),
        downstream_request_id: snapshot.downstream_request_id.clone(),
        upstream_request_id: snapshot.upstream_request_id.clone(),
        attempts: snapshot.attempts.max(1),
        first_response_ms: snapshot
            .first_content_at
            .or(snapshot.first_response_at)
            .map(|at| (at - started_at).max(0)),
        phase: snapshot.phase.as_str().to_string(),
        // 初始连接阶段没有单独时间戳，沿用请求开始时刻。
        phase_started_at: snapshot.phase_started_at.or(Some(started_at)),
        attempt_details: stored_attempt_details(&snapshot.attempts_detail),
        // `include_route=false` 时不重复写大字段，SQL 侧 `COALESCE(?13, route)` 保留已有快照。
        route: if include_route { snapshot.route.clone() } else { None },
        sensitive_hits: stored_sensitive_hits(&snapshot.sensitive_hits),
        privacy_hits: stored_privacy_hits(&snapshot.privacy_hits),
    }
}

pub use super::record_persist::record_entry;
pub(super) use super::record_persist::{stored_attempt_details, stored_privacy_hits, stored_sensitive_hits};

/// 按字符截断（超出部分用 `…` 收尾）。
pub fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// 边透传边记账的响应流。
///
/// ── 为什么包一层（而不是在 handler 里记账）────────────────────
/// 流式请求的「用户视角完成点」是**最后一个字节发完**，而 handler 在交出
/// 响应头时就返回了。包一层之后，明细的 durationMs 覆盖整个下发过程，
/// 客户端中途断开、上游断流这两种「非正常收尾」也能各记一条。
///
/// ── 透传是否受影响 ──────────────────────────────────────────
/// 不影响：本类型对每个 `Item` 原样转发（只补一个「是不是到 None 了」的
/// 观察），不读、不改、不缓存字节，也不吞错误。
///
/// ── 为什么还要认「收尾帧」（`terminals`）─────────────────────
/// 上面那条「跑到 `None` 才算成功」的判据，对**按帧收尾**的客户端是不成立的：
/// 它们在收到本协议的收尾帧时就已知这一轮结束，**当场关连接**，从不读到 EOF。
/// 于是 `Drop` 里那支「没跑到 None」的分支会被触发 —— 一次**成功**的请求被记成
/// 「响应流未完整下发」，并因「失败清零 token」的归一（`NewRequestEntry::normalize`）
/// 把真实用量一并抹掉。这不是偶发竞态：只要客户端这么收尾，它就**稳定**复现。
///
/// 实测到的两类客户端都这样：
///   - Codex Desktop（`/v1/responses`）：收到 `response.completed` 即断开；
///   - 任何读到 `data: [DONE]` 就停的 Chat 客户端（含 Node 的
///     `reader.cancel()` 写法）：`/v1/chat/completions` 同样中招。
///
/// 所以判据补一条：**已经下发过本协议的收尾帧** ⇒ 这一轮在协议层已经完整，
/// 之后客户端怎么关都算正常收尾。收尾帧表由调用方给（各入口知道自己发什么），
/// 本类型只做字节比对。
///
/// 注意这不改变「谁先到算谁」的语义：真中断（客户端在收尾帧之前就跑掉）仍然
/// 按 `STREAM_ABORTED` 记，`error` 也仍然由各转发层写进 telemetry。
struct TerminalScan {
    /// 待匹配的收尾帧字节特征
    frames: TerminalFrames,
    /// 跨 chunk 的匹配窗口：收尾帧可能被 TCP 分片切开
    ///
    /// 窗口只留「最长特征 - 1」个字节 —— 够接上被切开的那一段，又不会
    /// 随着整段响应无界增长（一次 SSE 响应动辄数百 KB）。
    window: Vec<u8>,
    /// 已经命中过（幂等标记，命中后不再扫）
    seen: bool,
}

impl TerminalScan {
    fn new(frames: TerminalFrames) -> Self {
        Self { frames, window: Vec::new(), seen: false }
    }

    /// 吃一段刚下发的字节，返回「本次是否首次命中收尾帧」。
    fn push(&mut self, chunk: &[u8]) -> bool {
        if self.seen || self.frames.is_empty() {
            return false;
        }
        // 窗口 = 上次残留 + 本段：收尾帧被 TCP 分片切开时，靠这段残留把两半接上
        self.window.extend_from_slice(chunk);
        let hit = self
            .frames
            .iter()
            .any(|frame| contains(&self.window, frame));
        // 只留「最长特征 - 1」个字节：比这更长的残留接不上任何一帧的开头，
        // 留着只会让窗口随响应体积无界增长（一次 SSE 响应动辄数百 KB）
        let longest = self.frames.iter().map(|frame| frame.len()).max().unwrap_or(0);
        let keep = longest.saturating_sub(1);
        if self.window.len() > keep {
            let drop = self.window.len() - keep;
            self.window.drain(..drop);
        }
        if hit {
            self.seen = true;
        }
        hit
    }
}

/// `haystack` 里是否包含 `needle`（空 needle 恒假）。
///
/// 逐字节朴素匹配：特征串最长也就 30 来个字节、窗口不超过它的两倍，
/// 单段响应里扫这点字节的开销可以忽略（对比之下，为它引一个字符串搜索
/// 依赖或写 KMP 都是过度设计）。
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|window| window == needle)
}

pub struct RecordingStream {
    inner: Option<Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>>,
    /// 收尾上下文；`take()` 走即表示「已记账」（保证恰好记一条）
    context: Option<RecordContext>,
    /// 收尾帧扫描器（`None` = 该入口没提供特征，等价于改前的行为）
    terminal: Option<TerminalScan>,
    /// 响应正文累积缓冲（`request_raw` 表的响应侧采集，见 [`RawCapture`]）
    raw: RawCapture,
    /// 流式内容首字与流速采样器（旁路观察最终下发给客户端的 SSE 字节）
    timing: Option<crate::server::core::upstream::stream_timing::StreamTimingTracker>,
}

impl RecordingStream {
    /// 带收尾帧识别的构造（见 [`RecordingStream`] 的说明）。
    ///
    /// `frames` 由调用方按自己那条协议给出（`terminal::CHAT` 等）——
    /// 三条入口**都必须**传自己那份：漏传等于退回改前的行为（客户端按帧收尾时
    /// 成功请求被记成中断），所以这里不再提供「不带特征」的构造入口。
    pub fn with_terminals(
        inner: Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
        mut context: RecordContext,
        frames: TerminalFrames,
    ) -> Self {
        context.is_stream = true;
        let terminal = if frames.is_empty() { None } else { Some(TerminalScan::new(frames)) };
        // 响应侧采集与请求侧同一道闸：调试模式或请求明细记录关着就不攒缓冲（零开销）——
        // 这里定格一次，本请求的响应侧行为此后不再看开关（见 `RawCapture` 的说明）
        let raw = RawCapture::new(
            crate::server::core::debug_traffic::captures_all() && context.stats.request_log_enabled(),
        );
        Self {
            inner: Some(inner),
            context: Some(context),
            terminal,
            raw,
            timing: Some(crate::server::core::upstream::stream_timing::StreamTimingTracker::new()),
        }
    }

    /// 记账并清空上下文（幂等：第二次调用什么都不做）。
    ///
    /// 响应正文在这里定稿：流的收尾点（跑到 None / 被丢弃）正是「正文完整了」
    /// 或「正文就这么多」的时刻，此后不再有字节。
    fn settle(&mut self, fallback_error: Option<String>) {
        if let Some(mut context) = self.context.take() {
            // 先释放内层流（触发 ForwardStream 等收口其上游采样摘要），再采集快照落账。
            drop(self.inner.take());
            if let Some(timing) = self.timing.take() {
                context.telemetry.commit_stream_timing(timing.finish());
            }
            // 流式路径构造时 raw_response 恒为 None，这里用缓冲定稿直接覆盖；
            // 若未来有入口想预填响应正文，那它不该再走流式包装（自相矛盾的约定）
            context.raw_response = self.raw.into_text();
            record_entry(&context, fallback_error);
            // 手动终止的令牌在此注销：流的结束点 = 请求不再在途（与
            // DisconnectGuard::complete 同一条生命周期；settle 由 Drop 兜底
            // 调用，所以「客户端断开」「流跑完」「服务退出」三条路都会走到这里）
            crate::server::core::upstream::cancellation::unregister(&context.telemetry.id());
        }
    }

    /// 本协议收尾帧是否已下发（`true` = 这一轮在协议层已经完整）
    fn terminal_seen(&self) -> bool {
        self.terminal.as_ref().is_some_and(|scan| scan.seen)
    }
}

impl futures::Stream for RecordingStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use futures::StreamExt;
        // 本类型的字段全部是 Unpin，自身也就 Unpin，get_mut 是安全的
        let this = self.get_mut();
        // 已记账（说明上游流已结束）→ 不再去 poll 上游，直接报结束
        if this.context.is_none() {
            return std::task::Poll::Ready(None);
        }
        let polled = match this.inner.as_mut() {
            Some(inner) => inner.poll_next_unpin(cx),
            None => std::task::Poll::Ready(None),
        };
        match &polled {
            std::task::Poll::Ready(Some(Ok(bytes))) => {
                // 传输首字节仅记兜底，真实语义首字与流速由 StreamTimingTracker 识别。
                if let Some(context) = &this.context {
                    if !bytes.is_empty() {
                        context.telemetry.note_transport_frame();
                    }
                    if let Some(at) = this.timing.as_mut().and_then(|timing| timing.feed(bytes)) {
                        context.telemetry.note_first_content(at);
                    }
                }
                // 采集完整响应副本，透传字节原样不动。
                this.raw.push(bytes);
                // 收尾帧识别：命中即说明客户端接下来随时可能断开，那属于正常收尾
                if let Some(scan) = &mut this.terminal {
                    if scan.push(bytes) {
                        logging::verbose(
                            "[Stats]",
                            "已下发协议收尾帧：此后客户端断开按正常收尾记账",
                        );
                    }
                }
            }
            std::task::Poll::Ready(Some(Err(_))) => {}
            std::task::Poll::Ready(None) => {}
            std::task::Poll::Pending => {}
        }
        if matches!(polled, std::task::Poll::Ready(None)) {
            this.settle(None);
        }
        polled
    }
}

impl Drop for RecordingStream {
    fn drop(&mut self) {
        // 走到这里说明响应流**没有**跑到 None 就被丢弃了。分两种：
        //   · 本协议的收尾帧已经下发过 → 客户端按协议收尾（正常），不写摘要；
        //   · 否则是真的提前丢弃（客户端中途断开 / 服务退出）→ 记一条中断摘要。
        // 两者都仍记一条 —— 请求确实发生了，控制流已经走到 settle 之外。
        if self.terminal_seen() {
            self.settle(None);
        } else {
            self.settle(Some(STREAM_ABORTED.to_string()));
        }
    }
}

/// 传递给 [`transformed_stream`] 转换闭包的输入事件。
///
/// - [`Chunk`](Self::Chunk)：上游到达一段原始字节分片；
/// - [`Eof`](Self::Eof)：上游流**正常结束**（未报错），通知转换状态机冲刷残留缓冲并补发终态帧。
pub enum TransformInput<'a> {
    Chunk(&'a [u8]),
    Eof,
}

/// 把一条响应流包进「协议转换 + 记账」两层的通用装配。
///
/// ── 为什么顺序是「先转换、后记账」────────────────────────────
/// `RecordingStream` 的职责是记账与首响采集，它必须看到**最终下发**的字节
/// （客户端视角的完成点）。协议转换层（Responses / Anthropic 的流式状态机）
/// 在它**里面**，于是：
///   转换器 → RecordingStream → axum Body
/// 首响时刻因此是「转换后的第一帧到达客户端」的时刻，与客户端感知一致。
///
/// `transform` 是一个「吃字节吐字节」的闭包：转换状态机自己持有，
/// 本函数不认识任何协议。
///
/// `terminals` 是**本协议收尾帧的字节特征**，由调用方按自己那条入口给出
/// （见 [`RecordingStream`] 的说明）—— 本函数同样只当字节比对，不做协议判断。
///
/// ── 为什么收 `Box<dyn Stream>` 而不是泛型 `S` ────────────────
/// 泛型要额外要求 `S: Unpin`（`flat_map` 的组合流不自动 Unpin），
/// 而调用点手里本来就是 `ForwardOutcome::Stream` 给的装箱流 —— 直接收装箱
/// 少一层泛型参数，也不必在调用点写 `Unpin` 约束。
pub fn transformed_stream(
    mut source: Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    context: RecordContext,
    terminals: TerminalFrames,
    mut transform: impl FnMut(TransformInput<'_>) -> Vec<Bytes> + Send + 'static,
) -> Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin> {
    use futures::StreamExt;
    use std::collections::VecDeque;
    use std::task::Poll;

    // 上游字节流 → 转换后的帧流；源流正常 EOF 时调用一次 Eof 兜底收尾，
    // 避免上游漏发或粘连 [DONE] 导致下游收不到 response.completed / message_stop。
    let mut pending: VecDeque<Result<Bytes, std::io::Error>> = VecDeque::new();
    let mut eof_sent = false;
    let converted = futures::stream::poll_fn(move |cx| loop {
        if let Some(item) = pending.pop_front() {
            return Poll::Ready(Some(item));
        }
        if eof_sent {
            return Poll::Ready(None);
        }
        match source.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                pending.extend(transform(TransformInput::Chunk(&chunk)).into_iter().map(Ok));
            }
            // 上游断流：把错误原样透出（由 axum 结束连接）
            Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
            Poll::Ready(None) => {
                eof_sent = true;
                pending.extend(transform(TransformInput::Eof).into_iter().map(Ok));
            }
            Poll::Pending => return Poll::Pending,
        }
    });
    Box::new(RecordingStream::with_terminals(Box::new(converted), context, terminals))
}

// ─── 响应构造 ───────────────────────────────────────────────

/// 非流式响应：`Content-Type: application/json; charset=utf-8` + 200。
///
/// 状态码固定 200：上游非 2xx 时转发层已经抛出（不会走到这里），
/// 与 Node 的 `res.writeHead(200, ...)` 一致。charset 显式写上 ——
/// 响应体里有中文（错误文案/思考内容）。
pub fn json_response(body: Value) -> Response {
    let text = match serde_json::to_string(&body) {
        Ok(text) => text,
        Err(error) => {
            // 序列化失败只可能是内部数据坏了：给一个 500，绝不 panic
            let message = format!("响应序列化失败: {error}");
            logging::log("[Model]", &format!("❌ {message}"));
            return GatewayError::with_status(500, message).payload_response();
        }
    };
    let mut response = Response::new(Body::from(text));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

/// 流式响应：`Content-Type: text/event-stream; charset=utf-8` +
/// `Cache-Control: no-cache` + `Connection: keep-alive`，状态码透传。
///
/// 收 `StatusCode` 而不是 `u16`：调用点要先做一次「非法码落 200」的归一
/// （记账要用同一个值），归一放在调用点、这里只负责下发。
pub fn sse_response(
    status: StatusCode,
    stream: Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
) -> Response {
    sse_response_with_keepalive(status, stream, true)
}

/// 流式响应：`Content-Type: text/event-stream; charset=utf-8` +
/// `Cache-Control: no-cache` + `Connection: keep-alive`，状态码透传。
///
/// 约束：`keepalive = true` 时，内层 `stream` 每次产出必须是完整 SSE 帧（行/事件边界对齐），
/// 否则静默补发的 `: keepalive\n\n` 会插入半行中间破坏下游解析。
pub fn sse_response_with_keepalive(
    status: StatusCode,
    stream: Box<dyn futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
    keepalive: bool,
) -> Response {
    let body = if keepalive {
        Body::from_stream(crate::server::core::stream_keepalive::KeepaliveStream::new(stream))
    } else {
        Body::from_stream(stream)
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
}

/// 非 2xx 的转发错误 → 按协议形态下发的错误响应。
///
/// 三条入口的错误体形态不同（OpenAI / Responses / Anthropic），所以形态由
/// 调用方给的闭包决定；本函数只负责把「状态码归一 + 记账」这两件共同的事做掉。
///
/// `convert` 收 `(status, error)`，返回该协议的错误响应体。
pub fn error_response(
    context: RecordContext,
    error: &GatewayError,
    convert: impl FnOnce(u16, &GatewayError) -> Response,
) -> Response {
    let status = error.http_status().as_u16();
    // 记账里的状态码必须与客户端看到的那个一致
    let recorded = RecordContext { status: i64::from(status), ..context };
    record_entry(&recorded, Some(error.message.clone()));
    convert(status, error)
}

// ─── 调试落盘 ───────────────────────────────────────────────

/// 调试落盘：原始 body + 一行 meta（覆盖写；**失败不影响请求**）。
///
/// 仅在开启调试模式（`debugMode`）时执行，关闭时不写任何调试文件，避免每个请求都覆写大请求体造成磁盘写放大。
/// 与 Node 版一致：目录不存在时创建，任何 IO 失败都静默吞掉 ——
/// 调试落盘是排障辅助，不能因为它失败就让用户的请求失败。
pub fn write_debug_files(body: &[u8], method: &str, path: &str, user_agent: &str) {
    if !config::debug_mode_level().is_all() {
        return;
    }
    let dir = config::config_dir().join(DEBUG_DIR);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let privacy = config::current().privacy_settings();
    let safe_body: std::borrow::Cow<'_, [u8]> = if privacy.settings.enabled {
        std::borrow::Cow::Owned(crate::server::core::privacy::redact_debug_body(
            body, path, &privacy,
        ))
    } else {
        std::borrow::Cow::Borrowed(body)
    };
    let _ = std::fs::write(dir.join(DEBUG_REQUEST_FILE), safe_body.as_ref());
    let meta = format!(
        "{} {method} {path} {}B ua={user_agent}",
        iso_timestamp(),
        safe_body.len(),
    );
    let _ = std::fs::write(dir.join(DEBUG_META_FILE), meta);
}

/// ISO-8601 UTC 时间戳（对应 Node 的 `new Date().toISOString()`）
pub fn iso_timestamp() -> String {
    let millis = logging::now_ms();
    match chrono::DateTime::from_timestamp_millis(millis) {
        Some(utc) => utc.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        None => String::new(),
    }
}

/// 请求体 sha256（十六进制小写）——去重键，对应 Node 的
/// `createHash('sha256').update(rawBody).digest('hex')`
pub fn sha256_hex(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(body);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests;
