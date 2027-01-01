//! 自定义提供商（用户自建的上游端点）：存储 + 校验。
//!
//! ── 与编译期内置注册表的区别（为什么单开一份存储）──────────────
//! 内置八家（`providers::PROVIDERS`）是**编译期**事实：id 是代码里的字面量、
//! 各家的凭证链路与协议翻译都是代码。自定义提供商是**运行期数据**：用户填
//! 名称、协议与基址，id 由本模块生成 —— 它不进 `ProviderKind` 枚举、不进
//! `PROVIDERS` 注册表，也不参与 `kind_from_id`（那条链路的未知判定必须保持
//! 「不认识就是不认识」）。
//!
//! 存放位置沿用配置模块的 kv 表：键 `customProviders`，值是 JSON 数组。
//! 读写口径与 `model_rules` 逐字同款（`config::current().raw()` 读、
//! `config::update_raw_field(KEY, value)` 写）—— 这样整个项目的「运行期可变
//! 配置」只有一套读写机制，排查时不必分心。
//!
//! ── 条目形状（对外契约，改动要前后端一起改）──────────────────
//! ```json
//! {
//!   "id": "custom-3f2a91b04c7e",   // custom- + 12 位小写十六进制（随机）
//!   "name": "我的网关",             // 1~64 字符
//!   "protocol": "chat_completions", // chat_completions / responses / anthropic
//!   "baseUrl": "https://api.example.com/v1",
//!   "enabled": true,
//!   "createdAt": 1730000000000,
//!   "models": [                     // 用户登记的模型清单（第二阶段起）
//!     { "id": "gpt-x", "enabled": true, "reasoning": "",
//!       "capabilities": { "maxInputTokens": 200000 } }  // 可选：能力位覆盖
//!   ],
//!   "mappings": [                   // 对外别名 → 上游模型 id 的映射（同上）
//!     { "alias": "my-alias", "target": "gpt-x", "enabled": true, "reasoning": "" }
//!   ],
//!   // per-provider 特判（可选，缺省即「无特判」；预置卡创建时写入）：
//!   "urlSuffix": "?beta=true",      // 追加到出站 URL 的查询串
//!   "headers": { "Anthropic-Beta": "…" },  // 合并到默认头上的静态额外头
//!   "extraBody": { "safety_identifier": "usr_…" }, // 合并到出站请求体顶层的自定义字段
//!   "extraBodyMode": "default",     // default（缺省补充） / override（强制覆盖）
//!   "anthropicToolType": "custom",  // 发 anthropic 上游时给工具补 type
//!   "clientEmulation": "opencode"   // 按 OpenCode 官方 CLI 的形状补齐请求
//! }
//! ```
//!
//! `models` / `mappings` 为什么放在**提供商记录**里而不是像内置家那样走
//! `modelRules`：内置家的清单来自适配器（远程目录 + 静态表），启停规则挂在
//! (provider, model id) 上；自定义家的清单本身就是用户逐条登记的运行期数据，
//! 「enabled」天然是每条记录自己的字段 —— 再套一层 modelRules 等于把同一份
//! 启停状态存两处（`set_models` 整表替换的语义也对不上「逐条开关」）。
//! 因此 modelRules 的 disabled/hidden **不适用于**自定义家（管理页也不进）。
//!
//! `capabilities`（可选的 per-model 能力位覆盖）遵同一条取舍：内置家那层覆盖
//! 存 `modelRules.capabilities`（清单是适配器给的，「上游值的纠正」是全局规则），
//! 自定义家的清单与它的元数据**都是这条记录自己的东西**，覆盖就落在条目上。
//! 两边的键名 / 归一 / 出口透出规则由 `core::capability` 统一（出口在
//! `bindings::public_models`：别名继承 target 的能力位）。
//!
//! ── 三条设计约束（改代码前务必读）───────────────────────────
//!   1. **id 用随机而不是时间戳/计数器**：卸载重装、多进程并发添加都不能
//!      撞号；`custom-` 前缀是「这是自定义家」的判据（`is_custom_provider_id`），
//!      去掉前缀就是一条普通随机串；
//!   2. **baseUrl 保存即规范化**：去首尾空白 + 去掉末尾斜杠。转发时拼路径
//!      （`{baseUrl}/chat/completions` 这类）会原样追加，留着末尾斜杠会拼出
//!      `//` 形态 —— 多数上游能容忍，但签名类网关（Anthropic 兼容端点做过
//!      URL 校验的）会拒，与其让用户在每个入口试错，不如落盘时归一；
//!   3. **apiKey 不进提供商记录**：它是**账号**的属性（同一家可以加多个账号、
//!      每个账号一把 key），落在账号记录的 `apiKey` 字段里（见
//!      `account_store::custom_accounts`）。提供商记录里只放「这家是谁」。
//!
//! ── 本阶段的范围（W 切片拆分）────────────────────────────────
//! 存储与管理 API、账号接入、**模型清单存储 + 目录/路由接线 + Chat
//! Completions 协议转发**（转发实现见 `providers::custom::forward`）。
//! `is_custom_provider_id` / `protocol_of` / `wire_model_for` 是转发层的
//! 判据入口。
//!
//! ── 协议清单与各协议的端点 ──────────────────────────────────
//! 协议是**记录的属性**（见 `PROTOCOLS`）：同一家可以按模型覆盖协议，
//! 实际生效的协议由 `effective_protocol_of_provider` 解析（模型级 > 模板
//! 推导 > 提供商默认）。协议决定两件事：转发层用哪种形状说话、网关对外
//! 暴露哪个端点。
//!
//! | 协议 | 上游形状 | 网关端点 |
//! |---|---|---|
//! | `chat_completions` | OpenAI Chat Completions | `/v1/chat/completions` |
//! | `responses` | OpenAI Responses | `/v1/responses` |
//! | `anthropic` | Anthropic Messages | `/v1/messages` |
//! | `gemini` | Google Gemini | `/v1/chat/completions`（翻译） |
//! | `images` | OpenAI Images（multipart） | `/v1/images/{generations,edits}` |
//! | `images_edits` | OpenAI Images 改图（**JSON 体**） | `/v1/images/edits` |
//! | `embeddings` | OpenAI Embeddings | `/v1/embeddings` |
//! | `rerank` | Rerank | `/v1/rerank` |
//! | `decisions` / `systemone` | OpenAI Decisions / System One | `/v1/decisions` / `/v1/systemone` |
//! | `tts` | OpenAI Speech（**标准透传**） | `/v1/audio/speech` |
//! | `gemini_tts` | Gemini `generateContent` + AUDIO（**翻译**） | `/v1/audio/speech` |
//! | `transcription` | OpenAI Audio Transcriptions（multipart 透传） | `/v1/audio/transcriptions` |
//!
//! `tts` 与 `gemini_tts` 是**两件事**：前者请求体原样转发、响应音频原样
//! 回来（上游本身就是 OpenAI 兼容 TTS 时选它）；后者由网关翻译成 Gemini 的
//! `generateContent`（原生 Gemini TTS 选它）。混用会让本该透传的上游被改写
//! 而报错。

mod bindings;
mod presets;
/// 自定义提供商**定义**的导入合并（账号导出文件里的 `customProviders` 段）。
///
/// `pub(crate)`：调用方是 `account_transfer::import_accounts` —— 账号导入的
/// 前置步骤（先有提供商，账号的外键才不悬空）。除此之外它不该被任何人触碰：
/// 定义的手工增删改走 `create` / `update` / `remove`，不走导入。
pub(crate) mod transfer;
pub use bindings::{enrich_model, public_models, resolve as resolve_binding, ResolvedBinding};

use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::server::config;
use crate::server::core::account_store::AccountStore;
use crate::server::core::capability;
use crate::server::core::egress;
use crate::server::core::models::model_id;
use crate::server::errors::GatewayError;
use crate::server::logging;

/// kv 键名：配置里这份数组的存放位置。
///
/// 与 `model_rules::KEY_MODEL_RULES` 同一口径 —— 它是 `config` 模块的普通
/// 顶层键，因此**绝不能**与 `db::schema::RESERVED_KV_KEYS` 相撞（撞名的后果
/// 见 `config` 模块头）。
pub const KEY_CUSTOM_PROVIDERS: &str = "customProviders";

/// 自定义 provider id 的前缀。
///
/// 判据的一部分：`is_custom_provider_id` 要求「以它开头**且**能在存储里找到」。
/// 单独以 `custom-` 开头的陌生 id（手改数据塞进来的）不算数 —— 那正是
/// 「注册表里没有、存储里也没有」的死 id，按未知处理（与全仓的 provider
/// 口径一致：不认识的 id 不猜成任何一家）。
pub const ID_PREFIX: &str = "custom-";

/// 协议枚举：OpenAI Chat Completions
pub const PROTOCOL_CHAT_COMPLETIONS: &str = "chat_completions";
/// 协议枚举：OpenAI Responses
pub const PROTOCOL_RESPONSES: &str = "responses";
/// 协议枚举：Anthropic Messages
pub const PROTOCOL_ANTHROPIC: &str = "anthropic";
/// 协议枚举：Google Gemini (`v1beta`)
pub const PROTOCOL_GEMINI: &str = "gemini";
/// 协议枚举：OpenAI Images（/v1/images/generations 与 /v1/images/edits，multipart）
pub const PROTOCOL_IMAGES: &str = "images";
/// 协议枚举：OpenAI Images 改图（**JSON 体**，只走 /v1/images/edits）
///
/// 与 `PROTOCOL_IMAGES` 的区别只有请求体形状：标准协议发 multipart
/// （OpenAI 形状），本协议发 JSON `{model, images:[{image_url}], prompt, …}`
/// —— 部分上游（如商汤）的改图接口只认 JSON。生成入口对本协议一律拒绝
/// （`image_edit_required`）。
pub const PROTOCOL_IMAGES_EDITS: &str = "images_edits";
/// 协议枚举：OpenAI Embeddings
pub const PROTOCOL_EMBEDDINGS: &str = "embeddings";
/// 协议枚举：Rerank（Cohere / Jina / SiliconFlow /v1/rerank）
pub const PROTOCOL_RERANK: &str = "rerank";
/// 协议枚举：OpenAI Decisions（/v1/decisions）
pub const PROTOCOL_DECISIONS: &str = "decisions";
/// 协议枚举：TypeSafe System One（/v1/systemone）
pub const PROTOCOL_SYSTEMONE: &str = "systemone";
/// 协议枚举：OpenAI Speech（/v1/audio/speech，**标准透传**）
///
/// 网关对外的形状与上游完全一致：请求体原样转发，响应体原样回给客户端
/// （音频字节 + 上游的 Content-Type）。上游本身就是 OpenAI 兼容的 TTS
/// （OpenAI 官方、OneAPI/NewAPI、SiliconFlow 等）时选它。
pub const PROTOCOL_TTS: &str = "tts";
/// 协议枚举：Gemini 语音合成（/v1/audio/speech，**翻译**成 Google AI Studio 的
/// `generateContent` + AUDIO）
///
/// 与 `PROTOCOL_TTS` 是两件事：这里由网关把 OpenAI 形状的请求翻译成
/// Gemini 的 `generateContent`，再把返回的裸 PCM 包成 WAV。原生 Gemini
/// TTS（`gemini-2.5-flash-preview-tts` 之类）选它。
pub const PROTOCOL_GEMINI_TTS: &str = "gemini_tts";
/// 协议枚举：OpenAI 语音转写（/v1/audio/transcriptions，multipart 标准透传）
///
/// 网关对外与上游均使用 OpenAI 标准的 `multipart/form-data`（`file` + `model` +
/// 可选参数如 `language` / `prompt` / `response_format` / `temperature` 等）；
/// 兼容 OpenAI Whisper、Groq、SiliconFlow、NewAPI 与本机 whisper 服务。
pub const PROTOCOL_TRANSCRIPTION: &str = "transcription";

/// 全部合法协议（校验用；顺序即错误文案与前端下拉的顺序）
pub const PROTOCOLS: &[&str] = &[
    PROTOCOL_CHAT_COMPLETIONS,
    PROTOCOL_RESPONSES,
    PROTOCOL_ANTHROPIC,
    PROTOCOL_GEMINI,
    PROTOCOL_IMAGES,
    PROTOCOL_IMAGES_EDITS,
    PROTOCOL_EMBEDDINGS,
    PROTOCOL_RERANK,
    PROTOCOL_DECISIONS,
    PROTOCOL_SYSTEMONE,
    PROTOCOL_TTS,
    PROTOCOL_GEMINI_TTS,
    PROTOCOL_TRANSCRIPTION,
];

/// 语音合成类的两个协议（都是「非对话」形态，走 /v1/audio/speech）。
pub fn is_speech_protocol(protocol: &str) -> bool {
    protocol == PROTOCOL_TTS || protocol == PROTOCOL_GEMINI_TTS
}

/// 语音转写协议（非对话形态，走 /v1/audio/transcriptions）。
pub fn is_transcription_protocol(protocol: &str) -> bool {
    protocol == PROTOCOL_TRANSCRIPTION
}

/// 展示名长度上限（字符数；1~64 是契约）
const MAX_NAME_CHARS: usize = 64;

/// 模型 id / 映射名的长度上限（字符数）。上游模型 id 一般几十字符，
/// 128 与 `model_rules` 的映射名上限同量级 —— 粘贴进一整段文档时不落盘。
const MAX_MODEL_ID_CHARS: usize = 128;
/// 映射别名（对外名）的长度上限（字符数；与 `model_rules::alias_valid` 同值）
const MAX_ALIAS_CHARS: usize = 128;
/// 思考等级绑定的长度上限（字符数；与 `model_rules::normalize_reasoning` 同值）
const MAX_REASONING_CHARS: usize = 32;

/// ── per-provider 特判字段（预置目录带来的上游修正）的长度上限 ──
/// urlSuffix（查询串，如 "?beta=true"）：查询串一般十几个字符，128 已宽容
const MAX_URL_SUFFIX_CHARS: usize = 128;
/// 静态额外头的条数上限。多数家只需要一两条（Anthropic-Beta / Referer 类），
/// 但**客户端形态伪装**的家要整包复刻官方客户端的头族：Cline Pass 预置卡就是
/// 9 条（与 `providers/cline/headers.rs` 的 DEFAULT_HEADERS 同一套，缺一条
/// 上游按客户端形态校验就会 403）。取 16 —— 容得下「整包复刻 + 几条自定义」，
/// 又仍然拦得住把 headers 当配置文件乱塞的手改数据。
const MAX_HEADER_ENTRIES: usize = 16;
/// 静态额外头的键 / 值长度上限：头名 RFC 形态几十字符、值（Anthropic-Beta 的
/// beta 清单）可能上百字符，512 不拦正常值、只拦把文档粘进来的手改数据
const MAX_HEADER_NAME_CHARS: usize = 64;
const MAX_HEADER_VALUE_CHARS: usize = 512;
/// 禁止用户通过自定义请求头覆写的传输层/逐跳头（避免伪造目标主机或破坏 HTTP 帧边界）
const FORBIDDEN_HEADER_NAMES: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
];
/// 自定义请求体注入模式：缺省补充（仅客户端未传或为 null 时注入）
pub const EXTRA_BODY_MODE_DEFAULT: &str = "default";
/// 自定义请求体注入模式：强制覆盖（始终覆盖请求体顶层同名字段）
pub const EXTRA_BODY_MODE_OVERRIDE: &str = "override";
/// 图片编辑出站请求格式：传统 OpenAI multipart/form-data 表单上传（默认）
pub const IMAGES_EDIT_STYLE_MULTIPART: &str = "multipart";
/// 图片编辑出站请求格式：OpenAI 新版 / 商汤等纯 JSON（images[].image_url）
pub const IMAGES_EDIT_STYLE_JSON: &str = "json";
/// 自定义请求体顶层字段条数 / 键长 / 序列化体量 / 嵌套深度上限
const MAX_EXTRA_BODY_ENTRIES: usize = 32;
const MAX_EXTRA_BODY_KEY_CHARS: usize = 64;
const MAX_EXTRA_BODY_JSON_BYTES: usize = 16 * 1024;
const MAX_EXTRA_BODY_DEPTH: usize = 8;

/// 是否为禁止在 `extraBody` 中改写的网关核心/内部字段。
///
/// `model` 归路由与模型映射管理，`stream` 归网关流式/聚合引擎管理（翻译协议恒以
/// `stream: true` 发上游），`_wb_*` 为跨协议内部元数据。
pub fn is_protected_extra_body_key(key: &str) -> bool {
    matches!(key, "model" | "stream") || key.starts_with("_wb_")
}

fn is_forbidden_header_name(name: &str) -> bool {
    FORBIDDEN_HEADER_NAMES
        .iter()
        .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
}

fn has_header_control_chars(text: &str) -> bool {
    text.chars()
        .any(|ch| ch == '\r' || ch == '\n' || ch == '\0' || (ch.is_control() && ch != '\t'))
}

fn json_depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(json_depth).max().unwrap_or(0),
        _ => 1,
    }
}
/// 工具 type 补齐的唯一合法值：MiniMax 的 Claude 兼容端点拒绝无 type 的工具
/// （`requireClaudeToolType`，参考实现 translator/concerns/toolCall.js），
/// 对应给每个工具补 `type: "custom"`。空串 = 按默认（无 type）。
pub const TOOL_TYPE_CUSTOM: &str = "custom";

/// 客户端形态伪装的唯一合法值：OpenCode 官方 CLI。开着它时转发会按官方客户端的
/// 形状补齐请求（`Bearer public` 匿名凭证、`ses_…` 会话头、`bash` / `read` 桩
/// 工具），否则 OpenCode Zen 的免费档一律 403 `FreeTierError`（实现与实测记录
/// 见 `providers::custom::emulation`）。空串 = 不伪装（默认）。
///
/// **它是 opt-in 且会改写请求体**，所以必须由**记录显式声明**（预置卡
/// 「OpenCode Zen」会写入它），不能按 baseUrl 猜 —— 猜错的后果是给别的上游
/// 塞两个假工具。
pub const CLIENT_EMULATION_OPENCODE: &str = "opencode";

/// ── 余额查询方案（`balanceScheme`）────────────────────────────
///
/// 上游**自家**有没有余额接口、怎么查，各家写法完全不同（金额型 / 百分比窗口
/// / 账号密码换 JWT / 控制台令牌 / API Key 签名），因此这条事实必须跟着记录走，
/// 不能按 baseUrl 猜。各取值的实现见 `providers::custom::balance`
/// （移植来源：OmniProxy 的六种 `BalanceScheme`，取值逐字相同，便于两仓对照；
/// 国际站 `zhipu_zai` 是本项目自研补充）。
///
/// ── 谁写这个键 ──────────────────────────────────────────────
/// **预置 API 卡片**（`ui/preset-providers.js` 的 `balance.scheme`）：用户从
/// 「预置 API」段点开 DeepSeek / NewAPI / 商汤日日新 这类卡片时，前端把方案
/// 一并提交，后端在这里校验后落盘。手工新建的自定义提供商不带这个键 ——
/// 方案只对「已经知道是哪一家」的预置上游成立（见下 baseUrl 兜底）。
///
/// ── 为什么读侧还要按 baseUrl 兜底识别 ────────────────────────
/// 这个键是本轮新加的：存量记录（同一次升级前从预置卡建的）没有它，而它们的
/// baseUrl 恰好是官方固定域名的那几家（DeepSeek / OpenCode Go / 智谱 /
/// 商汤）**可以可靠认出**，于是读侧按域名补一次，让它们升级后直接能用。
/// 自建上游（sub2api / NewAPI 的域名千奇百怪）没有兜底，必须重建一次或手改
/// 记录 —— 这两个方案的凭证本来就要用户自己填，多填一次不算门槛。
pub const BALANCE_SCHEME_SUB2API: &str = "sub2api";
pub const BALANCE_SCHEME_NEW_API: &str = "new_api";
pub const BALANCE_SCHEME_DEEPSEEK: &str = "deepseek";
pub const BALANCE_SCHEME_OPENCODE: &str = "opencode";
pub const BALANCE_SCHEME_SENSENOVA: &str = "sensenova";
pub const BALANCE_SCHEME_ZHIPU: &str = "zhipu";
/// 智谱国内站 **Coding 套餐**（`open.bigmodel.cn/api/coding/...` 或 `/api/anthropic`）：
/// 走 `/api/monitor/usage/quota/limit`，直接用账号自己的 API Key 查询 5 小时 / 周
/// Token 窗口与每月 MCP 工具次数，不需要浏览器控制台令牌。
pub const BALANCE_SCHEME_ZHIPU_CODING: &str = "zhipu_coding";
/// 智谱**国际站**（z.ai）：与国内站同一条账户报告接口、同一个信封，但
/// 鉴权与币种都不同（API Key 铸 SIGN 签名 / 美元），因此是独立方案而不是
/// `zhipu` 的一个参数 —— 方案决定「打哪里、用什么凭证」，凭证差异大到
/// 界面的「查询设置」字段表都不一样（国内站要控制台令牌，国际站不用填）。
pub const BALANCE_SCHEME_ZHIPU_ZAI: &str = "zhipu_zai";
/// 智谱国际站（z.ai）**Coding 套餐**（`api.z.ai/api/anthropic` 或 `/api/coding/...`）：
/// 走 `api.z.ai/api/monitor/usage/quota/limit`，直接用账号自己的 API Key 查询套餐余量。
pub const BALANCE_SCHEME_ZHIPU_ZAI_CODING: &str = "zhipu_zai_coding";
/// OpenRouter（`openrouter.ai/api/v1`）：直接用账号自己的 API Key 打 `{base}/credits`
/// 查询账户总充值与总消耗（美元），并兼容 `/key` 单密钥限额补充与受限 Key 回退。
pub const BALANCE_SCHEME_OPENROUTER: &str = "openrouter";
/// Kimi Code 订阅（`api.kimi.com/coding`）：直接用账号自己的 API Key 打
/// `api.kimi.com/coding/v1/usages`，查询 5 小时 / 月度窗口的剩余百分比。
pub const BALANCE_SCHEME_KIMI_CODE: &str = "kimi_code";

/// 全部合法方案（校验与读侧归一共用；顺序不影响行为）
pub const BALANCE_SCHEMES: &[&str] = &[
    BALANCE_SCHEME_SUB2API,
    BALANCE_SCHEME_NEW_API,
    BALANCE_SCHEME_DEEPSEEK,
    BALANCE_SCHEME_OPENCODE,
    BALANCE_SCHEME_SENSENOVA,
    BALANCE_SCHEME_ZHIPU,
    BALANCE_SCHEME_ZHIPU_CODING,
    BALANCE_SCHEME_ZHIPU_ZAI,
    BALANCE_SCHEME_ZHIPU_ZAI_CODING,
    BALANCE_SCHEME_OPENROUTER,
    BALANCE_SCHEME_KIMI_CODE,
];

/// 拉取上游模型清单的总超时（毫秒）。清单接口是一次性的管理动作，
/// 不参与对话转发的长连接口径（egress 的 read_timeout 是给 SSE 的）。
const FETCH_MODELS_TIMEOUT_MS: u64 = 15_000;
const MODEL_UPSTREAM_RESPONSE_MARKER: &str = "\n\n[AGENT2API_MODEL_UPSTREAM_RESPONSE_V1]:";
/// 失败诊断预览上限及非 2xx 错误响应读取上限（16 KiB），避免错误网页撑爆界面或内存。
const MAX_MODEL_UPSTREAM_RESPONSE_BYTES: usize = 16 * 1024;
/// 2xx 模型列表响应读取上限（8 MiB）：与失败诊断预览解耦，避免大型模型清单在 JSON 解析前被截断。
const MAX_MODEL_LIST_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// 读全量条目（容错：非数组 / 坏条目一律丢弃）。
///
/// 丢弃的判据只有一条：**不是带非空 id 的对象**。其余字段（name / protocol /
/// baseUrl / enabled）缺失时按各自默认值补齐（见 `item_of`），不在这里丢弃 ——
/// 「能列出来但编辑时才报缺字段」比「静默消失」好定位。
pub(crate) fn parse_items_from_raw(raw: &Map<String, Value>) -> Vec<Value> {
    let Some(items) = raw.get(KEY_CUSTOM_PROVIDERS).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items: Vec<Value> = items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let id = object.get("id").and_then(Value::as_str)?.trim();
            if id.is_empty() {
                return None;
            }
            Some(item_of(object))
        })
        .collect();
    // 对外契约是「按 createdAt 升序」。存储里本来就应当是这个顺序（create 追加），
    // 但手改配置/旧版本写入可能乱序，所以读取时**总是**重排一次 —— 稳定排序，
    // 同一个 createdAt（毫秒相同）保持原有相对顺序。
    items.sort_by_key(|item| {
        item.get("createdAt").and_then(Value::as_i64).unwrap_or(0)
    });
    items
}

pub(crate) fn shared_list() -> std::sync::Arc<Vec<Value>> {
    config::custom_providers_snapshot()
}

fn read_items() -> Vec<Value> {
    (*shared_list()).clone()
}

/// 一条存储条目 → 对外形态：补齐缺失的默认字段，**只有契约里的八个键**。
///
/// 为什么在这里做「补键」而不是原样透出：手改过的配置可能少一个 `enabled`，
/// 原样透出会让前端拿到 undefined，行为在多处分叉（开关渲染成关闭、过滤被跳过）。
/// 补齐后对外形态恒定，与新建路径写出来的字节一致。
///
/// `models` / `mappings` 同样在这里补默认（缺省空数组、坏条目丢弃）——
/// 转发热路径（`carriers_of_model` / `wire_model_for`）直接读本函数的产物，
/// 容错只在这一处做，读侧不必各自再判形状。
fn item_of(object: &Map<String, Value>) -> Value {
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(&id)
        .to_string();
    let protocol = object
        .get("protocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| valid_protocol(text))
        .unwrap_or(PROTOCOL_CHAT_COMPLETIONS)
        .to_string();
    let client_emulation = client_emulation_of(object.get("clientEmulation"));
    let base_url = migrate_base_url(
        object
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or(""),
        client_emulation == CLIENT_EMULATION_OPENCODE,
    );
    let mut models = model_entries_of(object.get("models"));
    let mut mappings = mapping_entries_of(object.get("mappings"));
    bindings::normalize(&mut models, &mut mappings);
    let mut item = json!({
        "id": id,
        "name": name,
        "protocol": protocol,
        "baseUrl": base_url,
        "enabled": object.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "createdAt": object.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
        "models": models,
        "mappings": mappings,
        // per-provider 特判字段：读侧容错归一（坏值按缺省丢弃，与 models 同一口径）。
        // 缺省即「无特判」—— 老记录没有这几个键，转发侧按缺省走。
        "urlSuffix": url_suffix_of(object.get("urlSuffix")),
        "headers": headers_of(object.get("headers")),
        "extraBody": extra_body_of(object.get("extraBody")),
        "extraBodyMode": extra_body_mode_of(object.get("extraBodyMode")),
        "imagesEditStyle": images_edit_style_of_record(object),
        "anthropicToolType": tool_type_of(object.get("anthropicToolType")),
        "clientEmulation": client_emulation,
        "stripAssistantReasoning": object.get("stripAssistantReasoning").and_then(Value::as_bool).unwrap_or(false),
        // 余额查询方案：**读侧也会按 baseUrl 兜底识别**（存量记录没有这个键，
        // 见 BALANCE_SCHEMES 的说明），所以这里给的不是原始值而是归一结果
        "balanceScheme": balance_scheme_of_record(object),
    });
    presets::write_key(&mut item, presets::key_of_record(object));
    item["userAgentOverridable"] = Value::Bool(crate::server::core::user_agent::custom_overridable(&item));
    item
}

/// 读侧归一：余额查询方案。
///
/// - 记录里**显式写了 `balanceScheme` 键**（含显式空串 `""`）：完全尊重写入值；
///   显式空串代表「不查余额」（手工自建 / 无余额模板 / 用户显式清除），**不再**
///   按 baseUrl 兜底回填；认不出的坏值同样按无方案处理；
/// - 只有**缺键或 null**（升级前落盘的旧记录）才按 [`infer_balance_scheme`] 兜底；
/// - 智谱国内 / 国际站按最终 `baseUrl` 自动在「套餐余量」与「账户钱包」两档间对齐，
///   让存量「GLM 中国 / GLM Coding」记录升级后无需重建即可直接切到套餐余量查询。
fn balance_scheme_of_record(object: &Map<String, Value>) -> String {
    let base_url = object
        .get("baseUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if let Some(raw) = object.get("balanceScheme") {
        if !raw.is_null() {
            let text = raw.as_str().map(str::trim).unwrap_or("");
            if text.is_empty() {
                return String::new();
            }
            return BALANCE_SCHEMES
                .iter()
                .find(|scheme| **scheme == text)
                .map(|scheme| resolve_balance_scheme(scheme, base_url).to_string())
                .unwrap_or_default();
        }
    }
    infer_balance_scheme(base_url)
        .unwrap_or("")
        .to_string()
}

fn url_path_lower(base_url: &str) -> String {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let path = url::Url::parse(&candidate)
        .map(|parsed| parsed.path().to_string())
        .unwrap_or_default();
    path.trim_end_matches('/').to_ascii_lowercase()
}

/// 是否为智谱（国内站 / 国际站）Coding 套餐推理端点（`/api/coding/...` 或 `/api/anthropic`）。
pub fn is_zhipu_coding_base_url(base_url: &str) -> bool {
    let path = url_path_lower(base_url);
    path == "/api/coding"
        || path.starts_with("/api/coding/")
        || path == "/api/anthropic"
        || path.starts_with("/api/anthropic/")
}

/// 是否为智谱标准按量付费端点（`/api/paas/...`）。
fn is_zhipu_payg_base_url(base_url: &str) -> bool {
    let path = url_path_lower(base_url);
    path == "/api/paas" || path.starts_with("/api/paas/")
}

/// 是否为 Kimi Code 订阅推理端点（`/coding` 或 `/coding/...`）。
pub fn is_kimi_code_base_url(base_url: &str) -> bool {
    let path = url_path_lower(base_url);
    path == "/coding" || path.starts_with("/coding/")
}

/// 按实际 `baseUrl` 对齐智谱余额方案（Coding 套餐端点走 `*_coding`，标准按量端点走钱包余额）。
pub fn resolve_balance_scheme<'a>(scheme: &'a str, base_url: &str) -> &'a str {
    match scheme {
        BALANCE_SCHEME_ZHIPU if is_zhipu_coding_base_url(base_url) => BALANCE_SCHEME_ZHIPU_CODING,
        BALANCE_SCHEME_ZHIPU_CODING if is_zhipu_payg_base_url(base_url) => BALANCE_SCHEME_ZHIPU,
        BALANCE_SCHEME_ZHIPU_ZAI if is_zhipu_coding_base_url(base_url) => {
            BALANCE_SCHEME_ZHIPU_ZAI_CODING
        }
        BALANCE_SCHEME_ZHIPU_ZAI_CODING if is_zhipu_payg_base_url(base_url) => {
            BALANCE_SCHEME_ZHIPU_ZAI
        }
        other => other,
    }
}

/// 按 baseUrl 兜底识别方案（**只认官方固定域名的那几家**，仅用于旧记录缺键时）。
///
/// 判据是主机名后缀，不是整串相等：这些上游的推理路径各家填得不一样
/// （`/v1` 有没有、coding 套餐与通用端点两条路），拿整串比会漏掉一半。
/// 自建上游（sub2api / NewAPI）刻意不在表内 —— 域名无从判断，猜错会把
/// 别的上游的余额接口当成它的打。
fn url_host_lower(base_url: &str) -> String {
    base_url
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn infer_balance_scheme(base_url: &str) -> Option<&'static str> {
    let host = url_host_lower(base_url);
    if host.is_empty() {
        return None;
    }
    let matches = |suffix: &str| host == suffix || host.ends_with(&format!(".{suffix}"));
    if matches("api.deepseek.com") {
        return Some(BALANCE_SCHEME_DEEPSEEK);
    }
    // OpenCode 的 Go 面（订阅制）才有 `/v1/usage`；免费档（Zen）没有余额接口，
    // 但两者同域 —— 方案本身只决定「打哪个路径」，免费档查了会失败并如实报错，
    // 不影响转发。客户端形态伪装与方案互不相干（见 `is_opencode_go_endpoint`）。
    if matches("opencode.ai") {
        return Some(BALANCE_SCHEME_OPENCODE);
    }
    // 智谱两站：Coding 套餐端点（`/api/coding/...` 或 `/api/anthropic`）走套餐余量接口；
    // 标准按量端点走账户钱包余额（国内站控制台令牌、国际站 API Key SIGN 签名）。
    if matches("bigmodel.cn") {
        return Some(if is_zhipu_coding_base_url(base_url) {
            BALANCE_SCHEME_ZHIPU_CODING
        } else {
            BALANCE_SCHEME_ZHIPU
        });
    }
    if matches("z.ai") {
        return Some(if is_zhipu_coding_base_url(base_url) {
            BALANCE_SCHEME_ZHIPU_ZAI_CODING
        } else {
            BALANCE_SCHEME_ZHIPU_ZAI
        });
    }
    if matches("sensenova.cn") {
        return Some(BALANCE_SCHEME_SENSENOVA);
    }
    if matches("openrouter.ai") {
        return Some(BALANCE_SCHEME_OPENROUTER);
    }
    // Kimi Code 订阅只认 `/coding` 路径：Moonshot 开放平台（`api.moonshot.cn` 等）
    // 不在本方案内，同域非 coding 路径也不猜。
    if matches("api.kimi.com") && is_kimi_code_base_url(base_url) {
        return Some(BALANCE_SCHEME_KIMI_CODE);
    }
    None
}

fn is_sensenova_image_json_provider(preset_key: &str, base_url: &str) -> bool {
    preset_key.trim().eq_ignore_ascii_case("sensenova")
        || url_host_lower(base_url) == "token.sensenova.cn"
}

fn default_images_edit_style_for(preset_key: &str, base_url: &str) -> &'static str {
    if is_sensenova_image_json_provider(preset_key, base_url) {
        IMAGES_EDIT_STYLE_JSON
    } else {
        IMAGES_EDIT_STYLE_MULTIPART
    }
}

fn normalize_images_edit_style_str(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case(IMAGES_EDIT_STYLE_JSON) {
        Some(IMAGES_EDIT_STYLE_JSON)
    } else if trimmed.eq_ignore_ascii_case(IMAGES_EDIT_STYLE_MULTIPART) {
        Some(IMAGES_EDIT_STYLE_MULTIPART)
    } else {
        None
    }
}

fn images_edit_style_of_record(object: &Map<String, Value>) -> String {
    if let Some(raw) = object.get("imagesEditStyle").filter(|value| !value.is_null()) {
        if let Some(style) = raw.as_str().and_then(normalize_images_edit_style_str) {
            return style.to_string();
        }
        return IMAGES_EDIT_STYLE_MULTIPART.to_string();
    }
    let preset_key = presets::key_of_record(object);
    let base_url = object
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    default_images_edit_style_for(&preset_key, base_url).to_string()
}

/// 某自定义提供商的余额查询方案（`None` = 这一家没接余额查询）。
///
/// ── 为什么走 [`config::with_raw`] 而不是 `get()` ─────────────
/// 消费方是账号公开形态的构建（`account_store::store_view`，**逐账号**调用），
/// 而 `get()` 会经 `list()` 克隆整份配置（含提示词全文）。这里只需要一条记录
/// 里的一个字段，借读锁现读即可（闭包内是纯内存动作，见 `with_raw` 的约束）。
pub fn balance_scheme_of(provider_id: &str) -> Option<String> {
    let id = provider_id.trim();
    if id.is_empty() {
        return None;
    }
    let scheme = config::with_raw(|raw| {
        let items = raw.get(KEY_CUSTOM_PROVIDERS)?.as_array()?;
        let item = items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))?
            .as_object()?;
        let scheme = balance_scheme_of_record(item);
        (!scheme.is_empty()).then_some(scheme)
    })?;
    scheme
}

/// 某条自定义账号实际生效的余额查询方案（计入账号级 `baseUrl` 覆盖项）。
pub fn balance_scheme_for_account(
    provider_id: &str,
    base_url_override: Option<&str>,
) -> Option<String> {
    let scheme = balance_scheme_of(provider_id)?;
    let override_url = base_url_override.map(str::trim).unwrap_or("");
    if override_url.is_empty() {
        Some(scheme)
    } else {
        Some(resolve_balance_scheme(&scheme, override_url).to_string())
    }
}

/// 读侧归一：urlSuffix。合法形态 = 空串（无特判）或 `?` 开头、无空白、
/// 长度有限的查询串（如 `?beta=true`）；坏值一律按无特判处理 —— 导入的
/// 定义不该因为一个畸形后缀整条被拒，丢弃后转发仍然可用。
fn url_suffix_of(value: Option<&Value>) -> String {
    let text = value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let usable = text.starts_with('?')
        && text.len() >= 2
        && text.len() <= MAX_URL_SUFFIX_CHARS
        && !text.chars().any(char::is_whitespace);
    if usable { text.to_string() } else { String::new() }
}

/// 读侧归一：静态额外头。支持对象形态 `{"Name": "value"}`（标准落盘与 API 形态）与
/// 数组形态 `[{name, value}]`；只收合法的非空字符串键值对（上限 [`MAX_HEADER_ENTRIES`]
/// 条，键/值超长截断，剔除含控制字符或禁止覆写的传输头）；同名头（不区分大小写）后到的赢。
fn headers_of(value: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(raw) = value else {
        return out;
    };
    let mut push_pair = |raw_key: &str, raw_value: &str| {
        let key = truncate_chars(raw_key.trim(), MAX_HEADER_NAME_CHARS);
        let val = truncate_chars(raw_value.trim(), MAX_HEADER_VALUE_CHARS);
        if key.is_empty()
            || val.is_empty()
            || key.contains(':')
            || key.chars().any(char::is_whitespace)
            || has_header_control_chars(&key)
            || has_header_control_chars(&val)
            || is_forbidden_header_name(&key)
        {
            return;
        }
        if let Some(existing) = out
            .keys()
            .find(|existing| existing.eq_ignore_ascii_case(&key))
            .cloned()
        {
            out.remove(&existing);
        } else if out.len() >= MAX_HEADER_ENTRIES {
            return;
        }
        out.insert(key, Value::String(val));
    };
    if let Some(object) = raw.as_object() {
        for (key, value) in object {
            if let Some(text) = value.as_str() {
                push_pair(key, text);
            }
        }
        return out;
    }
    if let Some(entries) = raw.as_array() {
        for entry in entries.iter().take(MAX_HEADER_ENTRIES * 2) {
            let Some(object) = entry.as_object() else { continue };
            if let Some(name) = object.get("name").and_then(Value::as_str) {
                if let Some(text) = object.get("value").and_then(Value::as_str) {
                    push_pair(name, text);
                }
            } else {
                for (key, value) in object {
                    if let Some(text) = value.as_str() {
                        push_pair(key, text);
                    }
                }
            }
        }
    }
    out
}

/// 读侧归一：自定义请求体字段（JSON 对象）。坏条目、受保护字段、超深或超体量项按缺省跳过，
/// 避免手改或导入的脏配置阻断整条提供商读取。
fn extra_body_of(value: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(object) = value.and_then(Value::as_object) else {
        return out;
    };
    for (raw_key, val) in object {
        if out.len() >= MAX_EXTRA_BODY_ENTRIES {
            break;
        }
        let key = raw_key.trim();
        if key.is_empty()
            || key.chars().count() > MAX_EXTRA_BODY_KEY_CHARS
            || key.chars().any(char::is_control)
            || is_protected_extra_body_key(key)
            || json_depth(val) > MAX_EXTRA_BODY_DEPTH
        {
            continue;
        }
        out.insert(key.to_string(), val.clone());
        if serde_json::to_string(&Value::Object(out.clone()))
            .map(|text| text.len() > MAX_EXTRA_BODY_JSON_BYTES)
            .unwrap_or(true)
        {
            out.remove(key);
            break;
        }
    }
    out
}

/// 读侧归一：自定义请求体注入模式（`default` = 缺省补充；`override` = 强制覆盖）。
fn extra_body_mode_of(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if text.eq_ignore_ascii_case(EXTRA_BODY_MODE_OVERRIDE) {
        EXTRA_BODY_MODE_OVERRIDE.to_string()
    } else {
        EXTRA_BODY_MODE_DEFAULT.to_string()
    }
}

/// 读侧归一：工具 type 补齐。目前只有 `custom` 一个合法值（空 = 默认）。
fn tool_type_of(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if text.eq_ignore_ascii_case(TOOL_TYPE_CUSTOM) {
        TOOL_TYPE_CUSTOM.to_string()
    } else {
        String::new()
    }
}

/// 读侧归一：客户端形态伪装。目前只有 `opencode` 一个合法值（空 = 不伪装）。
///
/// 与 `tool_type_of` 同一口径：认不出的值按「不伪装」处理 —— 伪装会改写请求体，
/// 宁可少伪装一次（表现为上游 403，能查）也不要把一个手改坏的值当成开关打开。
fn client_emulation_of(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if text.eq_ignore_ascii_case(CLIENT_EMULATION_OPENCODE) {
        CLIENT_EMULATION_OPENCODE.to_string()
    } else {
        String::new()
    }
}

/// 读取容错：`models` 数组 → 归一后的条目列表（非数组 / 坏条目一律丢弃）。
///
/// 丢弃的判据与 `read_items` 同一取向：**不是带非空 id 的对象**就不要 ——
/// 一条没有 id 的模型登记对路由毫无意义，留着只会让转发侧多一次空判。
/// 长度超限（手改数据塞进来的超长值）**不丢弃、截断**：读取路径的职责是
/// 「能显示、能使用」，把脏值裁进合法范围比整条消失好定位。
fn model_entries_of(value: Option<&Value>) -> Vec<Value> {
    let mut entries: Vec<Value> = Vec::new();
    for item in value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let Some(object) = item.as_object() else {
            continue;
        };
        let id = truncate_chars(
            object.get("id").and_then(Value::as_str).map(str::trim).unwrap_or(""),
            MAX_MODEL_ID_CHARS,
        );
        if id.is_empty() {
            continue;
        }
        if entries.iter().any(|model| model_id(model).eq_ignore_ascii_case(&id)) {
            continue;
        }
        let mut entry = json!({
            "id": id,
            "enabled": object.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            "reasoning": truncate_chars(
                object.get("reasoning").and_then(Value::as_str).map(str::trim).unwrap_or(""),
                MAX_REASONING_CHARS,
            ),
        });
        if let Some(protocol) = object
            .get("protocol")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| valid_protocol(text))
        {
            if let Some(map) = entry.as_object_mut() {
                map.insert("protocol".to_string(), Value::String(protocol.to_string()));
            }
        }
        if let Some(edit_style) = object
            .get("imagesEditStyle")
            .and_then(Value::as_str)
            .and_then(normalize_images_edit_style_str)
        {
            if let Some(map) = entry.as_object_mut() {
                map.insert("imagesEditStyle".to_string(), Value::String(edit_style.to_string()));
            }
        }
        if let Some(service_tier) = object
            .get("serviceTier")
            .and_then(Value::as_str)
            .and_then(normalize_custom_service_tier_str)
        {
            if let Some(map) = entry.as_object_mut() {
                map.insert("serviceTier".to_string(), Value::String(service_tier.to_string()));
            }
        }
        // 能力位覆盖（可选的稀疏表，键名与归一规则见 `core::capability`：
        // 内置家的同一层覆盖在 `modelRules.capabilities`，两处共用该模块的判定）。
        // **空表不落键**：老记录（没有这个键的）读回再写时一个字节都不多，
        // 配置文件不被无谓扰动 —— 与 `reasoning` 拿空串占位刚好相反，
        // 那个是必填字段的默认值，这个是可选的覆盖层。
        let capabilities = capability::normalize_object(object.get("capabilities"));
        if !capabilities.is_empty() {
            if let Some(map) = entry.as_object_mut() {
                map.insert("capabilities".to_string(), Value::Object(capabilities));
            }
        }
        entries.push(entry);
    }
    entries
}

/// 读取容错：`mappings` 数组 → 归一后的条目列表（判据见 [`model_entries_of`]）。
///
/// 比模型多一条判据：**alias 与 target 缺一不可** —— 只有别名的映射指不到
/// 任何上游模型（写了等于没写），只有 target 的映射没有对外名（永远不会有
/// 请求命中它）。两者都在才算一条可用的映射。
fn mapping_entries_of(value: Option<&Value>) -> Vec<Value> {
    let mut entries: Vec<Value> = Vec::new();
    for item in value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let Some(object) = item.as_object() else {
            continue;
        };
        let alias = truncate_chars(
            object.get("alias").and_then(Value::as_str).map(str::trim).unwrap_or(""),
            MAX_ALIAS_CHARS,
        );
        let target = truncate_chars(
            object.get("target").and_then(Value::as_str).map(str::trim).unwrap_or(""),
            MAX_MODEL_ID_CHARS,
        );
        if alias.is_empty() || target.is_empty() {
            continue;
        }
        if entries.iter().any(|mapping| mapping.get("alias").and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case(&alias))
            && mapping.get("target").and_then(Value::as_str).is_some_and(|id| id.eq_ignore_ascii_case(&target)))
        { continue; }
        let mut entry = json!({
            "alias": alias,
            "target": target,
            "enabled": object.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            "reasoning": truncate_chars(
                object.get("reasoning").and_then(Value::as_str).map(str::trim).unwrap_or(""),
                MAX_REASONING_CHARS,
            ),
        });
        if let Some(service_tier) = object
            .get("serviceTier")
            .and_then(Value::as_str)
            .and_then(normalize_custom_service_tier_str)
        {
            if let Some(map) = entry.as_object_mut() {
                map.insert("serviceTier".to_string(), Value::String(service_tier.to_string()));
            }
        }
        entries.push(entry);
    }
    entries
}

/// 按字符截断（超过上限的部分裁掉，不 panic）
fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// 整份写回（唯一写路径）。
///
/// 返回是否写盘成功；失败时**调用方必须当成整体失败**（新值没有生效）——
/// 与 `model_rules::save` 一样，落库失败由 `config::update_raw_field` 自己
/// 打日志，这里只把布尔交给上层，不再重复记一条。
fn write_items(items: &[Value]) -> bool {
    config::update_raw_field(KEY_CUSTOM_PROVIDERS, Value::Array(items.to_vec()))
}

/// 当前全部自定义提供商（按 createdAt 升序）。
pub fn list() -> Vec<Value> {
    read_items()
}

/// 摘要形态的自定义家列表（`{id, label, count}`）——「可选哪些家」这类候选表的
/// **自定义家那一半**（另一半是注册表，见 `providers::summary_json`）。
///
/// 形状与注册表那一份**逐键一致**：消费方（`api::keys_api` 的「可用提供商」候选）
/// 把两张表首尾拼成一张候选表，形状不同就得在拼接处再写一层适配，而那种适配层
/// 只会让「加一个字段忘了另一边」的事故重演 —— 形状一致时，界面拿到的就是一张
/// 无差别的表（它本来也不该知道哪一项是自定义家）。
///
/// `label` 取 `name`：用户起的名字就是这一家的展示名（与 `label_of` 同一口径，
/// 回退 id 而不是「未知」——见 `providers::label_of` 的说明）。
///
/// 为什么 `count` 由调用方算而不是在这里数：账号在 `AccountStore` 里，本模块是
/// 配置层、不认识它（与 `providers::summary_json` 同一取舍）。也正因为只借一个
/// 计数闭包，两张表的 `count` 必然同口径 —— 都是「这家现在有几个账号」。
pub fn summary_json<F>(count: F) -> Vec<Value>
where
    F: Fn(&str) -> usize,
{
    shared_list()
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?;
            let label = item.get("name").and_then(Value::as_str).unwrap_or(id);
            Some(json!({ "id": id, "label": label, "count": count(id) }))
        })
        .collect()
}

/// 按 id 取一条；不存在返回 None。
pub fn get(id: &str) -> Option<Value> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    shared_list()
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .cloned()
}

/// 仅读取计价目录匹配所需的 `(presetKey, baseUrl)`（均已小写去空白），
/// 避免逐模型计价时克隆整条自定义提供商 JSON（含全部 models / mappings）。
pub fn pricing_meta(id: &str) -> Option<(String, String)> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let list = shared_list();
    let item = list
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))?;
    let preset = item
        .get("presetKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let base_url = item
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some((preset, base_url))
}

/// 这个 id 是不是**已注册的自定义提供商**。
///
/// 判据两条都要满足：以 [`ID_PREFIX`] 开头、且能在存储里找到。只看前缀会让
/// 「手改数据塞进来的 custom-xxx」被当成真家（账号写入、级联删除都会认它，
/// 而它没有协议与基址，转发阶段必然失败）；只看存储又太慢且语义不清。
///
/// 消费方：`providers::label_of`（展示名回退）、`api::accounts::add_account`
/// 的分派、账号公开形态的兜底判断，以及下一阶段的转发热路径（先判这里，
/// 再决定走不走自定义通道）。
pub fn is_custom_provider_id(id: &str) -> bool {
    let id = id.trim();
    id.starts_with(ID_PREFIX)
        && shared_list()
            .iter()
            .any(|item| item.get("id").and_then(Value::as_str) == Some(id))
}

/// 自定义提供商的展示名；不存在返回 None（调用方决定回退到什么）。
pub fn label_of(id: &str) -> Option<String> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    shared_list()
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|item| item.get("name").and_then(Value::as_str).map(str::to_string))
}

/// 自定义提供商的协议；不存在返回 None。
///
/// 下一阶段转发的分派依据（三选一的协议翻译）；本阶段供管理 API 与排查使用。
pub fn protocol_of(id: &str) -> Option<String> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    shared_list()
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|item| item.get("protocol").and_then(Value::as_str).map(str::to_string))
}

/// 针对已知多协议混合提供商（如 OpenCode Go）及非对话专用模型命名，按模型 ID 推导默认推荐协议。
pub fn infer_preset_model_protocol(provider: &Value, model_id: &str) -> Option<&'static str> {
    let default_protocol = provider
        .get("protocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or(PROTOCOL_CHAT_COMPLETIONS);
    if default_protocol != PROTOCOL_ANTHROPIC
        && default_protocol != PROTOCOL_GEMINI
        && default_protocol != PROTOCOL_IMAGES
    {
        if let Some(decision_proto) =
            crate::server::core::providers::decisions::inferred_decision_protocol(provider, model_id)
        {
            return Some(decision_proto);
        }
    }
    let is_opencode_go = provider
        .get("presetKey")
        .and_then(Value::as_str)
        .is_some_and(|key| key.eq_ignore_ascii_case("opencode-go"))
        || provider
            .get("baseUrl")
            .and_then(Value::as_str)
            .is_some_and(is_opencode_go_endpoint);
    if is_opencode_go {
        let trimmed = model_id.trim();
        let bare = trimmed.rsplit('/').next().unwrap_or(trimmed).to_ascii_lowercase();
        if bare.starts_with("claude") {
            return Some(PROTOCOL_ANTHROPIC);
        } else if bare.starts_with("gpt-")
            || bare.starts_with("o1")
            || bare.starts_with("o3")
            || bare.starts_with("o4")
            || bare.starts_with("codex")
        {
            return Some(PROTOCOL_RESPONSES);
        }
    }
    if default_protocol != PROTOCOL_ANTHROPIC
        && default_protocol != PROTOCOL_GEMINI
        && default_protocol != PROTOCOL_IMAGES
    {
        if crate::server::core::providers::rerank::looks_like_rerank_model(model_id) {
            return Some(PROTOCOL_RERANK);
        }
        if crate::server::core::providers::embeddings::looks_like_embedding_model(model_id) {
            return Some(PROTOCOL_EMBEDDINGS);
        }
    }
    None
}

/// 解析某个自定义提供商在指定请求模型下的**实际生效协议**：
/// 优先级：单模型显式配置的 `protocol` > 预置多协议模板（如 OpenCode Go）按模型推导 > 提供商默认 `protocol`。
pub fn effective_protocol_of_provider(provider: &Value, requested_model: Option<&str>) -> String {
    let default_protocol = provider
        .get("protocol")
        .and_then(Value::as_str)
        .filter(|text| valid_protocol(text))
        .unwrap_or(PROTOCOL_CHAT_COMPLETIONS);
    let Some(requested) = requested_model.map(str::trim).filter(|text| !text.is_empty()) else {
        return default_protocol.to_string();
    };
    let target = bindings::resolve(provider, requested)
        .map(|(wire, _)| wire)
        .unwrap_or_else(|| requested.to_string());
    if let Some(models) = provider.get("models").and_then(Value::as_array) {
        if let Some(entry) = models
            .iter()
            .find(|item| model_id(item).eq_ignore_ascii_case(&target))
        {
            if let Some(explicit) = entry
                .get("protocol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| valid_protocol(text))
            {
                return explicit.to_string();
            }
        }
    }
    if let Some(inferred) = infer_preset_model_protocol(provider, &target) {
        return inferred.to_string();
    }
    default_protocol.to_string()
}

/// 解析某个自定义提供商在指定请求模型下的**实际生效图片编辑格式**（`"multipart"` 或 `"json"`）：
/// 优先级：单模型显式配置的 `imagesEditStyle` > 提供商 `imagesEditStyle`（或商汤默认推导）。
pub fn effective_images_edit_style_of_provider(
    provider: &Value,
    requested_model: Option<&str>,
) -> &'static str {
    if let Some(requested) = requested_model.map(str::trim).filter(|text| !text.is_empty()) {
        let target = bindings::resolve(provider, requested)
            .map(|(wire, _)| wire)
            .unwrap_or_else(|| requested.to_string());
        if let Some(models) = provider.get("models").and_then(Value::as_array) {
            if let Some(entry) = models
                .iter()
                .find(|item| model_id(item).eq_ignore_ascii_case(&target))
            {
                if let Some(explicit) = entry
                    .get("imagesEditStyle")
                    .and_then(Value::as_str)
                    .and_then(normalize_images_edit_style_str)
                {
                    return explicit;
                }
            }
        }
    }
    if let Some(style) = provider
        .get("imagesEditStyle")
        .and_then(Value::as_str)
        .and_then(normalize_images_edit_style_str)
    {
        return style;
    }
    let preset_key = provider
        .get("presetKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    default_images_edit_style_for(preset_key, base_url)
}

/// 按提供商 ID 与请求模型解析实际生效协议；提供商不存在返回 None。
pub fn effective_protocol_for(id: &str, requested_model: Option<&str>) -> Option<String> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    shared_list()
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
        .map(|provider| effective_protocol_of_provider(provider, requested_model))
}

/// 新建一个自定义提供商：`{name, protocol, baseUrl}` → 落盘后的完整条目。
///
/// `apiKey` **刻意不在本函数的处理范围**：它是账号的属性（见模块头），由
/// 调用方（`api::custom_providers::create`）在拿到 provider id 之后写进
/// 第一个账号记录。
pub fn create(payload: &Value) -> Result<Value, String> {
    let object = payload
        .as_object()
        .ok_or_else(|| "请求体必须是 JSON 对象".to_string())?;
    let name = normalize_name(object.get("name"))?;
    let protocol = normalize_protocol(object.get("protocol"))?;
    let base_url = normalize_base_url(
        object
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )?;
    let preset_key = presets::validate(object.get("presetKey"))?;
    let id = new_provider_id()?;
    let balance_scheme = {
        let scheme = validate_balance_scheme(object.get("balanceScheme"))?;
        if scheme.is_empty() {
            String::new()
        } else {
            resolve_balance_scheme(&scheme, &base_url).to_string()
        }
    };
    let initial_models = match object.get("models") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(raw)) => {
            let entries = validate_model_entries(raw)?;
            let groups = config::routing_profiles();
            if entries
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .any(|model| groups.group_for_id(model).is_some())
            {
                return Err("模型的对外 ID 已被自定义路由组占用".to_string());
            }
            entries
        }
        Some(_) => return Err("models 必须是数组".to_string()),
    };
    let mut item = json!({
        "id": id,
        "name": name,
        "protocol": protocol,
        "baseUrl": base_url,
        "enabled": true,
        "createdAt": logging::now_ms(),
        "models": initial_models,
        "mappings": [],
        // per-provider 特判字段（预置目录带来的上游修正），见 validate_* 的说明
        "urlSuffix": validate_url_suffix(object.get("urlSuffix"))?,
        "headers": validate_headers(object.get("headers"))?,
        "extraBody": validate_extra_body(object.get("extraBody"))?,
        "extraBodyMode": validate_extra_body_mode(object.get("extraBodyMode"))?,
        "imagesEditStyle": validate_images_edit_style(object.get("imagesEditStyle"), Some((&preset_key, &base_url)))?,
        "anthropicToolType": validate_tool_type(object.get("anthropicToolType"))?,
        "clientEmulation": validate_client_emulation(object.get("clientEmulation"))?,
        "stripAssistantReasoning": validate_strip_assistant_reasoning(object.get("stripAssistantReasoning"))?,
        // 余额查询方案（预置卡片提交，见 BALANCE_SCHEMES 的说明）
        "balanceScheme": balance_scheme,
    });
    presets::write_key(&mut item, preset_key);
    let mut items = read_items();
    items.push(item.clone());
    if !write_items(&items) {
        return Err("保存失败：配置写入未成功（请检查磁盘空间与配置目录权限）".to_string());
    }
    Ok(item)
}

/// 更新一个自定义提供商：字段缺省不动，改 protocol / baseUrl 时同样校验。
///
/// 为什么不支持改 `id` / `createdAt`：前者是账号记录外键的指向目标（改了会让
/// 名下账号变成孤儿），后者是排序依据 —— 两者都是身份的一部分，不是可编辑属性。
pub fn update(id: &str, payload: &Value) -> Result<Value, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("缺少提供商 id".to_string());
    }
    let object = payload
        .as_object()
        .ok_or_else(|| "请求体必须是 JSON 对象".to_string())?;
    let mut items = read_items();
    let Some(index) = items
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id))
    else {
        return Err(format!("自定义提供商不存在: {id}"));
    };
    // 逐项取值：**只在请求里带了合法值时才改**。非法值一律报错（不静默忽略）——
    // 「保存成功但没生效」比一条明确的 400 难排查得多。
    let current = items[index].clone();
    let mut merged = current.as_object().cloned().unwrap_or_default();
    if let Some(value) = object.get("name") {
        let name = normalize_name(Some(value))?;
        merged.insert("name".to_string(), Value::String(name));
    }
    if let Some(value) = object.get("protocol") {
        let protocol = normalize_protocol(Some(value))?;
        merged.insert("protocol".to_string(), Value::String(protocol));
    }
    if let Some(value) = object.get("baseUrl") {
        let base_url = normalize_base_url(value.as_str().unwrap_or(""))?;
        merged.insert("baseUrl".to_string(), Value::String(base_url));
    }
    if let Some(value) = object.get("enabled") {
        let enabled = value
            .as_bool()
            .ok_or_else(|| "enabled 必须是布尔值".to_string())?;
        merged.insert("enabled".to_string(), Value::Bool(enabled));
    }
    // 特判字段同样按 patch 语义收：带键才动，非法值报错（与上面同一取向）。
    // 编辑弹窗不发这三个键，所以从预置创建的家在改名 / 改协议后特判原样保留。
    if let Some(value) = object.get("urlSuffix") {
        merged.insert(
            "urlSuffix".to_string(),
            Value::String(validate_url_suffix(Some(value))?),
        );
    }
    if let Some(value) = object.get("headers") {
        merged.insert(
            "headers".to_string(),
            Value::Object(validate_headers(Some(value))?),
        );
    }
    if let Some(value) = object.get("extraBody") {
        merged.insert(
            "extraBody".to_string(),
            Value::Object(validate_extra_body(Some(value))?),
        );
    }
    if let Some(value) = object.get("extraBodyMode") {
        merged.insert(
            "extraBodyMode".to_string(),
            Value::String(validate_extra_body_mode(Some(value))?),
        );
    }
    if let Some(value) = object.get("imagesEditStyle") {
        merged.insert(
            "imagesEditStyle".to_string(),
            Value::String(validate_images_edit_style(Some(value), None)?),
        );
    }
    if let Some(value) = object.get("anthropicToolType") {
        merged.insert(
            "anthropicToolType".to_string(),
            Value::String(validate_tool_type(Some(value))?),
        );
    }
    if let Some(value) = object.get("clientEmulation") {
        merged.insert(
            "clientEmulation".to_string(),
            Value::String(validate_client_emulation(Some(value))?),
        );
    }
    if let Some(value) = object.get("stripAssistantReasoning") {
        merged.insert("stripAssistantReasoning".to_string(), Value::Bool(validate_strip_assistant_reasoning(Some(value))?));
    }
    // 余额查询方案：与上面同一 patch 语义（带键才动）。编辑弹窗不发它 ——
    // 方案是「这一家是谁」的派生事实，用户改协议 / 改名不该顺手把它改掉；
    // 要清掉它得显式传空串（存储层读侧认空 = 无方案，不再按域名兜底）。
    // 若本次修改了 baseUrl 且原本开着智谱方案，同步按新地址对齐套餐/钱包档。
    if let Some(value) = object.get("balanceScheme") {
        let scheme = validate_balance_scheme(Some(value))?;
        let current_base = merged
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("");
        let resolved = if scheme.is_empty() {
            String::new()
        } else {
            resolve_balance_scheme(&scheme, current_base).to_string()
        };
        merged.insert("balanceScheme".to_string(), Value::String(resolved));
    } else if object.get("baseUrl").is_some() {
        let current_scheme = merged
            .get("balanceScheme")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if !current_scheme.is_empty() {
            let current_base = merged
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("");
            merged.insert(
                "balanceScheme".to_string(),
                Value::String(resolve_balance_scheme(&current_scheme, current_base).to_string()),
            );
        }
    }
    let updated = Value::Object(merged);
    items[index] = updated.clone();
    if !write_items(&items) {
        return Err("保存失败：配置写入未成功（请检查磁盘空间与配置目录权限）".to_string());
    }
    Ok(updated)
}

/// 删除一个自定义提供商，**并级联删除该家名下的全部账号**；返回删掉的账号数。
///
/// ── 为什么级联删除是必须的（而不是留给用户手删）──────────────
/// 账号记录的归属是 `provider` 字符串字段。提供商删掉后，那些账号会变成
/// 「指向一个不存在家的孤儿」：界面分组里挂着、路由候选链里永远排不上、
/// 用户想清理还得逐条点删。这与 `model_rules::remove_custom` 顺带清理孤儿
/// 规则是同一个取舍 —— 删除动作的语义是「这一家我不要了」，占着的东西一起清。
///
/// ── 顺序：先删账号，再删提供商 ───────────────────────────────
/// 账号删除可能因为数据库不可用而失败；那种情况下提供商**必须保留**（否则
/// 留下一批孤儿账号，比「什么都没发生」更难恢复）。反过来（提供商写失败、
/// 账号已删）只会留下一个账号数为 0 的提供商，用户重试一次即可 —— 两个方向的
/// 后果不对等，所以顺序不可交换。
pub fn remove(id: &str, store: &AccountStore) -> Result<usize, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("缺少提供商 id".to_string());
    }
    if get(id).is_none() {
        return Err(format!("自定义提供商不存在: {id}"));
    }
    let accounts_removed = store
        .remove_custom_accounts(id)
        .map_err(|error| error.message)?;
    let mut items = read_items();
    items.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
    if !write_items(&items) {
        return Err("保存失败：配置写入未成功（请检查磁盘空间与配置目录权限）".to_string());
    }
    Ok(accounts_removed)
}

// ─── 模型清单与映射（第二阶段：目录 / 路由 / 转发的数据源）──────

/// 该家的模型清单（归一后；`item_of` 已补默认，这里只是取键）。
///
/// 消费方：目录聚合（`providers::custom` 的追加）、`carriers_of_model` 的
/// 能力判定、以及管理弹窗的回显。**enabled 过滤不在这一层做** —— 「清单」
/// 与「清单里可用的部分」是两个口径（对齐 `catalog::manifest_for` 与
/// `advertised_manifest_for` 的分工），调用方按需过滤。
pub fn models_of(id: &str) -> Vec<Value> {
    get(id)
        .and_then(|item| item.get("models").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// 该家的映射表（归一后；判据见 [`models_of`]）。
pub fn mappings_of(id: &str) -> Vec<Value> {
    get(id)
        .and_then(|item| item.get("mappings").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// **整体替换**该家的 `models` 与 `mappings` 两个键并落盘（UI 弹窗整表保存）。
///
/// ── 为什么是「整体替换」而不是逐条增删 ────────────────────────
/// 模型管理弹窗的交互是「编辑一份本地副本 → 点保存」：允许顺序调整、批量
/// 启停、一次改多条 reasoning。逐条 API 要么把顺序丢失、要么逼前端发 N 个
/// 请求且中途失败会留下半成品。整表替换的语义与弹窗一一对应，回滚也简单
/// （失败即整体不生效，见 `write_items` 的说明）。
///
/// ── 整体读写下的键保护 ────────────────────────────────────────
/// 记录是**整体读写**的（`read_items` / `write_items`），本函数必须先把
/// 既有记录完整取出来、只改这两个键再写回 —— 直接写一个只含这两键的对象
/// 会把 name / protocol / baseUrl / enabled 全部冲掉。校验在写入前完成：
/// 非法值（空 id、超长、类型不对）一律 400，绝不静默丢弃 —— 「保存成功但
/// 没生效」比一条明确的错误难排查得多。
///
/// 返回更新后的**完整记录**（响应契约 `{provider: ...}` 直接透传给前端重绘）。
pub fn set_models(id: &str, models: Value, mappings: Value) -> Result<Value, GatewayError> {
    let id = id.trim();
    if id.is_empty() {
        return Err(GatewayError::bad_request("缺少提供商 id"));
    }
    let models_raw = models.as_array().ok_or_else(|| GatewayError::bad_request("models 必须是数组"))?;
    let mappings_raw = mappings.as_array().ok_or_else(|| GatewayError::bad_request("mappings 必须是数组"))?;
    let models = validate_model_entries(models_raw).map_err(GatewayError::bad_request)?;
    let mappings = validate_mapping_entries(mappings_raw).map_err(GatewayError::bad_request)?;
    config::try_update_raw_field(KEY_CUSTOM_PROVIDERS, |value| {
        let items = value.as_array_mut().ok_or_else(|| GatewayError::with_status(404, format!("自定义提供商不存在: {id}")))?;
        let stored = items.iter_mut().find(|item| item.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| GatewayError::with_status(404, format!("自定义提供商不存在: {id}")))?;
        let previous = stored.as_object().map(item_of).unwrap_or(Value::Null);
        let groups = config::routing_profiles();
        if models.iter().filter_map(|item| item.get("id").and_then(Value::as_str))
            .chain(mappings.iter().filter_map(|item| item.get("alias").and_then(Value::as_str)))
            .any(|model| groups.group_for_id(model).is_some()) {
            return Err(GatewayError::with_status(409, "模型或映射的对外 ID 已被自定义路由组占用"));
        }
        bindings::validate_change(&previous, &models, &mappings)?;
        let map = stored.as_object_mut().ok_or_else(|| GatewayError::bad_request("自定义提供商记录损坏"))?;
        map.insert("models".to_string(), Value::Array(models.clone()));
        map.insert("mappings".to_string(), Value::Array(mappings.clone()));
        Ok(item_of(map))
    }, || GatewayError::new("保存失败：配置写入未成功，本次修改未生效；请检查磁盘空间与配置目录权限"))
}

/// 「这个名字由哪些自定义家提供」（`catalog::providers_for_model` 的自定义段）。
///
/// 判据（三条同时成立才算承载）：该家 `enabled=true`，且存在一条 **enabled**
/// 的同 id 模型，或一条 **enabled** 且 `alias==name` 的映射。名字比较
/// `eq_ignore_ascii_case` —— 与全仓的模型名匹配口径一致（`model_rules` 的
/// 模块头），客户端传 `GPT-X` 与 `gpt-x` 必须落到同一条登记上。
///
/// 注意这里**不查账号、不查 baseUrl**：它回答的是「能力」（谁登记了这个
/// 名字），「此刻可不可用」由目录聚合（还要求有启用账号）与转发层（账号
/// 选路失败会如实报错）分层回答 —— 与内置家的 `manifest_for` 同一分工。
///
/// 性能：单次 `read_items()` 遍历（配置是进程级快照，无磁盘 IO）；
/// 转发热路径每请求调用一两次，无需缓存。
pub fn carriers_of_model(name: &str) -> Vec<String> {
    let name = name.trim();
    if name.is_empty() { return Vec::new(); }
    shared_list()
        .iter()
        .filter(|provider| bindings::resolve(provider, name).is_some())
        .filter_map(|provider| provider.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// 发给某个自定义家时应使用的**上游真名**与思考等级绑定。
///
/// ── 解析优先级（与 `catalog::wire_target_for_provider` 对齐但数据源不同）──
///   ① 存在 enabled 且 `alias == 请求名` 的映射 → 真名 = 该映射的 `target`、
///      等级 = 该映射的 `reasoning`（映射上没绑则空）；
///   ② 否则存在 enabled 的同 id 模型（忽略 ASCII 大小写）→ 真名 = 该模型
///      条目登记的精确 `id`（保留上游原始大小写，供大小写敏感上游使用）、
///      等级 = 该模型上绑的 `reasoning`；
///   ③ 都不命中 → 真名 = 请求名、等级 = None（防御：正常选路下不会发生，
///      候选链就是按 [`carriers_of_model`] 算的）。
///
/// 名字比较一律 `eq_ignore_ascii_case`（理由同 [`carriers_of_model`]）。
///
/// ── 与思考等级注入的约定（`providers::custom::forward`）────────
/// 返回的 `Some(level)` 表示「这条映射 / 模型上绑了等级」；注入还要满足两个
/// 条件（在调用方判，这里不重复）：客户端请求体里**没有**显式给
/// `reasoning_effort` / `reasoning`（用户显式意图优先于默认绑定），且等级不是
/// `off`/`none`（本网关不向任何上游发「关闭思考」字段，判据
/// `model_rules::reasoning_is_off`）。名字与等级**同源同次解析** —— 拆成两次
/// 调用就会出现「A 条映射改了名、B 条映射的等级被注入」的串味。
pub fn wire_binding_for(provider_id: &str, requested_name: &str) -> ResolvedBinding {
    let stripped = crate::server::core::providers::catalog::split_provider_prefixed_model(requested_name)
        .filter(|(target_provider, _)| target_provider.eq_ignore_ascii_case(provider_id))
        .map(|(_, inner)| inner);
    let requested = stripped.as_deref().unwrap_or(requested_name).trim();
    get(provider_id)
        .and_then(|provider| bindings::resolve_binding(&provider, requested))
        .unwrap_or_else(|| ResolvedBinding {
            model: requested.to_string(),
            reasoning: None,
            service_tier: None,
        })
}

pub fn wire_model_for(provider_id: &str, requested_name: &str) -> (String, Option<String>) {
    let binding = wire_binding_for(provider_id, requested_name);
    (binding.model, binding.reasoning)
}

/// 路由分组已选定上游目标模型时的直接解析（不经别名重定向）：
/// 保留模型清单中的精确大小写，并继承该默认模型在模型管理中绑定的思考等级与速度档位。
pub fn direct_wire_binding_for(provider_id: &str, target_model: &str) -> ResolvedBinding {
    let target = target_model.trim();
    get(provider_id)
        .and_then(|provider| bindings::resolve_direct_binding(&provider, target))
        .unwrap_or_else(|| ResolvedBinding {
            model: target.to_string(),
            reasoning: None,
            service_tier: None,
        })
}

pub fn direct_wire_model_for(provider_id: &str, target_model: &str) -> (String, Option<String>) {
    let binding = direct_wire_binding_for(provider_id, target_model);
    (binding.model, binding.reasoning)
}

/// **服务端代理拉取**上游的模型清单（`POST /api/custom-providers/fetch-models`）。
///
/// 为什么由网关代拉而不是浏览器直连：桌面壳的页面跑在本地 origin 上，
/// 直连会撞上游的 CORS；且 apiKey 只在服务端流转（公开形态刻意不含它），
/// 让前端自己去拉就得把 key 交给页面 —— 两条理由都指向同一做法。
///
/// ── URL 与鉴权（各协议的 baseUrl 惯例不同，别拼错）─────────────
///   - `chat_completions` / `responses`：baseUrl 惯例**带 /v1**（如
///     `https://api.example.com/v1`）→ 拼 `{baseUrl}/models`；
///   - `anthropic`：baseUrl 惯例是**不带 /v1 的根地址**（如
///     `https://api.anthropic.com`）→ 拼 `{baseUrl}/v1/models`。
///   鉴权：前两者 `Authorization: Bearer <key>`；anthropic 是
///   `x-api-key` + `anthropic-version: 2023-06-01`（它的鉴权头不是 Bearer）。
///
/// key 取该家**第一个可用账号**的凭证（`first_custom_credential`：启用且
/// 「apiKey 非空 **或** 声明了无需鉴权」，按优先级升序 —— 与转发选路的
/// 「队首优先」同口径）；一个都没有时报「请先添加账号」。账号配了出网代理就
/// 带上（`ResolvedProxy`），没有则直连。
///
/// ── 凭证为空时**不发鉴权头**（2026-09 修）──────────────────────
/// 无需鉴权的上游（本地 Ollama、OpenCode Zen 的免费档）在 `/models` 上
/// 本来就不校验凭证。旧实现在这里无条件拼 `Authorization: Bearer `（空）或
/// `x-api-key: `，严格的上游会直接 401 —— 而这条路径以前根本走不到（空 key
/// 的账号被 `first_custom_credential` 过滤掉了，见那个函数的说明）。
/// **有意不套 `clientEmulation` 的伪装头**：`/models` 实测无需伪装即可 200，
/// 多套一层只会让这条管理动作也跟着上游的形态校验一起坏掉。
///
/// 响应解析：OpenAI 与 anthropic 的清单形态相同（`{data: [{id}]}`），
/// 取每个条目的非空 `id`。**不落盘** —— 清单拉回来给前端确认后再调
/// `set_models`，拉取与保存是弹窗里的两步。
pub async fn fetch_upstream_models(
    provider_id: &str,
    store: &AccountStore,
) -> Result<Vec<String>, String> {
    let provider = get(provider_id)
        .ok_or_else(|| format!("自定义提供商不存在: {}", provider_id.trim()))?;
    let protocol = provider
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or(PROTOCOL_CHAT_COMPLETIONS)
        .to_string();
    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if base_url.is_empty() {
        return Err("该提供商没有配置 baseUrl，无法拉取模型清单".to_string());
    }
    let credential = store
        .first_custom_credential(provider_id)
        .ok_or_else(|| {
            "请先添加账号：拉取模型清单需要一条启用且可用（填了 apiKey，或声明了无需鉴权）的账号"
                .to_string()
        })?;
    if let Some(message) = &credential.proxy_error {
        return Err(message.clone());
    }
    let extra_headers = provider
        .get("headers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let ua = crate::server::core::user_agent::override_value(provider_id, &credential.user_agent);
    fetch_upstream_models_with_params(
        &protocol,
        &base_url,
        credential.api_key.trim(),
        &extra_headers,
        ua,
        credential.proxy.as_ref(),
        !credential.proxy_direct,
    )
    .await
}

/// 草稿态拉取上游模型清单（新增自定义提供商时，尚未创建 providerId 即可预览并勾选模型）。
pub async fn fetch_upstream_models_draft(payload: &Value) -> Result<Vec<String>, String> {
    let object = payload
        .as_object()
        .ok_or_else(|| "请求体必须是 JSON 对象".to_string())?;
    let protocol = normalize_protocol(object.get("protocol"))?;
    let base_url = normalize_base_url(
        object
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )?;
    let no_auth = object
        .get("noAuth")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let api_key = if no_auth {
        ""
    } else {
        object
            .get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
    };
    if !no_auth && api_key.is_empty() {
        return Err("请先填写 API Key，或勾选「该上游无需鉴权」后再获取模型".to_string());
    }
    let extra_headers = validate_headers(object.get("headers"))?;
    let raw_proxy = object.get("proxy");
    let proxy_direct = crate::server::core::proxies::is_direct_config(raw_proxy);
    let (proxy, proxy_error) = match crate::server::core::proxies::resolve_account_proxy(raw_proxy) {
        Some(crate::server::core::proxies::ProxyResolution::Resolved(proxy))
            if !proxy.host.trim().is_empty() && proxy.port.is_some_and(|port| port > 0) =>
        {
            (Some(proxy), None)
        }
        Some(_) => (
            None,
            Some("所选代理不可用，请检查网络代理配置后重试".to_string()),
        ),
        None => (None, None),
    };
    if let Some(message) = proxy_error {
        return Err(message);
    }
    let raw_ua = object
        .get("userAgent")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let ua = if crate::server::core::user_agent::custom_overridable(&Value::Object(object.clone())) {
        raw_ua
    } else {
        ""
    };
    fetch_upstream_models_with_params(
        &protocol,
        &base_url,
        api_key,
        &extra_headers,
        ua,
        proxy.as_ref(),
        !proxy_direct,
    )
    .await
}

async fn fetch_upstream_models_with_params(
    protocol: &str,
    base_url: &str,
    api_key: &str,
    extra_headers: &Map<String, Value>,
    user_agent_override: &str,
    proxy: Option<&crate::server::core::proxies::ResolvedProxy>,
    system_proxy_when_unset: bool,
) -> Result<Vec<String>, String> {
    fetch_upstream_models_with_limits(
        protocol,
        base_url,
        api_key,
        extra_headers,
        user_agent_override,
        proxy,
        system_proxy_when_unset,
        MAX_MODEL_LIST_RESPONSE_BYTES,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_upstream_models_with_limits(
    protocol: &str,
    base_url: &str,
    api_key: &str,
    extra_headers: &Map<String, Value>,
    user_agent_override: &str,
    proxy: Option<&crate::server::core::proxies::ResolvedProxy>,
    system_proxy_when_unset: bool,
    max_list_bytes: usize,
) -> Result<Vec<String>, String> {
    let base = base_url.trim_end_matches('/');
    let url = if protocol == PROTOCOL_GEMINI {
        crate::server::core::protocol::gemini::models_list_url(base_url)
    } else if protocol == PROTOCOL_ANTHROPIC && !base.ends_with("/v1") {
        format!("{base}/v1/models")
    } else {
        format!("{base}/models")
    };
    let client = egress::client_for_policy(proxy, system_proxy_when_unset);
    let mut builder = client
        .get(&url)
        .timeout(Duration::from_millis(FETCH_MODELS_TIMEOUT_MS));
    // 凭证为空（无需鉴权的账号）时**一个鉴权头都不发**：空 Bearer 对严格的上游
    // 等同凭证错误，与「这家不要凭证」的语义正好相反（见函数头的说明）。
    // 顺序与转发路径保持一致：默认鉴权头 → 提供商静态自定义头（同名覆盖）→ 账号 UA 覆盖。
    let api_key = api_key.trim();
    let mut headers: Vec<(String, String)> = Vec::new();
    if !api_key.is_empty() {
        if protocol == PROTOCOL_GEMINI {
            headers.push(("x-goog-api-key".to_string(), api_key.to_string()));
        } else if protocol == PROTOCOL_ANTHROPIC {
            headers.push(("x-api-key".to_string(), api_key.to_string()));
            headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
        } else {
            headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
        }
    }
    for (key, value) in extra_headers {
        let Some(text) = value.as_str() else { continue };
        match headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
        {
            Some(slot) => slot.1 = text.to_string(),
            None => headers.push((key.clone(), text.to_string())),
        }
    }
    crate::server::core::user_agent::apply(&mut headers, user_agent_override);
    for (key, value) in headers {
        builder = builder.header(key, value);
    }
    let mut response = builder.send().await.map_err(|error| {
        format!(
            "上游请求失败（请求地址：{url}）: {}",
            egress::describe_error_detail(&error)
        )
    })?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_ok = response_ok(status);
    let read_cap = if is_ok {
        max_list_bytes
    } else {
        MAX_MODEL_UPSTREAM_RESPONSE_BYTES
    };
    let (text, body_truncated, response_complete) =
        read_bounded_model_response(&mut response, read_cap).await;
    let is_html = crate::server::core::auth_http::looks_like_html(&content_type, &text);
    if !is_ok {
        let excerpt = if is_html {
            String::new()
        } else {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                String::new()
            } else if trimmed.chars().count() <= 160 {
                format!("：{trimmed}")
            } else {
                let head: String = trimmed.chars().take(157).collect();
                format!("：{head}...")
            }
        };
        let message = match status {
            404 => format!(
                "模型列表接口不存在（HTTP 404，请求地址：{url}）：请检查 Base URL 是否多了或少了 /v1{excerpt}"
            ),
            401 | 403 => format!(
                "上游认证失败（HTTP {status}，请求地址：{url}）：请检查 API Key 是否有效或具备权限{excerpt}"
            ),
            _ if is_html => format!(
                "上游返回 HTTP {status} 且内容为 HTML 网页（请求地址：{url}）：请检查 Base URL 或上游防护拦截"
            ),
            _ => format!("上游返回 HTTP {status}（请求地址：{url}）{excerpt}"),
        };
        return Err(with_model_upstream_response(&message, &text, status, &content_type, api_key, extra_headers, body_truncated, response_complete));
    }
    if !response_complete {
        let message = format!("读取上游响应中断（请求地址：{url}）");
        return Err(with_model_upstream_response(
            &message,
            &text,
            status,
            &content_type,
            api_key,
            extra_headers,
            body_truncated,
            response_complete,
        ));
    }
    if body_truncated {
        let message = if is_html {
            format!(
                "上游返回了 HTML 网页而非模型列表 JSON（请求地址：{url}）：Base URL 可能缺少或多余 /v1，或请求落到了前端页面"
            )
        } else {
            format!(
                "上游模型列表响应过大（超过 {} 上限，请求地址：{url}）",
                format_model_list_limit(max_list_bytes)
            )
        };
        return Err(with_model_upstream_response(
            &message,
            &text,
            status,
            &content_type,
            api_key,
            extra_headers,
            body_truncated,
            response_complete,
        ));
    }
    let payload: Value = match serde_json::from_str(&text) {
        Ok(payload) => payload,
        Err(error) => {
            let message = if is_html {
                format!(
                    "上游返回了 HTML 网页而非模型列表 JSON（请求地址：{url}）：Base URL 可能缺少或多余 /v1，或请求落到了前端页面"
                )
            } else {
                format!("上游响应不是合法 JSON（请求地址：{url}）: {error}")
            };
            return Err(with_model_upstream_response(&message, &text, status, &content_type, api_key, extra_headers, body_truncated, response_complete));
        }
    };
    let ids = if protocol == PROTOCOL_GEMINI {
        crate::server::core::protocol::gemini::parse_upstream_models(&payload)
    } else {
        payload
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    Ok(ids)
}

fn format_model_list_limit(max_bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if max_bytes >= MIB && max_bytes % MIB == 0 {
        format!("{} MB", max_bytes / MIB)
    } else {
        format!("{max_bytes} 字节")
    }
}

/// Read upstream response bytes up to `max_bytes`.
/// For 2xx model lists we use a multi-MB cap so valid catalogs can be parsed before
/// any failure diagnostic is trimmed down to `MAX_MODEL_UPSTREAM_RESPONSE_BYTES`.
async fn read_bounded_model_response(
    response: &mut reqwest::Response,
    max_bytes: usize,
) -> (String, bool, bool) {
    let read_limit = max_bytes.saturating_add(1);
    let mut bytes = Vec::with_capacity(max_bytes.min(64 * 1024));
    let mut truncated = false;
    let mut complete = true;
    while bytes.len() < read_limit {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(_) => {
                complete = false;
                break;
            }
        };
        let take = (read_limit - bytes.len()).min(chunk.len());
        bytes.extend_from_slice(&chunk[..take]);
        if bytes.len() > max_bytes {
            truncated = true;
            bytes.truncate(max_bytes);
            break;
        }
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let utf8_err = err.utf8_error();
            let mut bytes = err.into_bytes();
            if truncated && utf8_err.error_len().is_none() {
                bytes.truncate(utf8_err.valid_up_to());
                String::from_utf8(bytes).unwrap_or_default()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            }
        }
    };
    (text, truncated, complete)
}

/// Preserve the actual failed response separately from the human-readable diagnosis.
/// Cap untrusted provider data and redact credentials before it crosses the API boundary.
fn with_model_upstream_response(
    message: &str,
    body: &str,
    status: u16,
    content_type: &str,
    api_key: &str,
    extra_headers: &Map<String, Value>,
    response_truncated: bool,
    response_complete: bool,
) -> String {
    let mut safe_message = message.to_string();
    let mut safe_body = body.to_string();
    for secret in std::iter::once(api_key).chain(extra_headers.iter().filter_map(|(name, value)| {
        let sensitive_name = ["auth", "token", "key", "secret", "pass", "cookie", "credential"]
            .iter()
            .any(|part| name.to_ascii_lowercase().contains(part));
        sensitive_name.then(|| value.as_str()).flatten()
    })) {
        let secret = secret.trim();
        if !secret.is_empty() {
            safe_message = safe_message.replace(secret, "[已脱敏]");
            safe_body = safe_body.replace(secret, "[已脱敏]");
        }
    }
    let truncated = response_truncated || safe_body.len() > MAX_MODEL_UPSTREAM_RESPONSE_BYTES;
    if safe_body.len() > MAX_MODEL_UPSTREAM_RESPONSE_BYTES {
        let mut boundary = MAX_MODEL_UPSTREAM_RESPONSE_BYTES;
        while boundary > 0 && !safe_body.is_char_boundary(boundary) {
            boundary -= 1;
        }
        safe_body.truncate(boundary);
    }
    let evidence = json!({
        "status": status,
        "contentType": content_type,
        "body": safe_body,
        "bodyBytes": body.len(),
        "truncated": truncated,
        "complete": response_complete,
    });
    format!("{safe_message}{MODEL_UPSTREAM_RESPONSE_MARKER}{evidence}")
}

/// 上游清单接口是否成功（2xx 即可：个别网关会回 200 以外的成功码）
fn response_ok(status: u16) -> bool {
    (200..300).contains(&status)
}

/// 写入校验：模型 ID、开关与能力必须合法，重复 ID（忽略大小写）直接报错。
fn validate_model_entries(raw: &[Value]) -> Result<Vec<Value>, String> {
    let mut entries: Vec<Value> = Vec::new();
    for (position, item) in raw.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(format!("models 第 {} 项必须是对象", position + 1));
        };
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if id.is_empty() {
            return Err(format!("models 第 {} 项缺少模型 id", position + 1));
        }
        if id.chars().count() > MAX_MODEL_ID_CHARS {
            return Err(format!(
                "模型 id 过长（最多 {MAX_MODEL_ID_CHARS} 个字符）"
            ));
        }
        let reasoning = validate_reasoning(object.get("reasoning"))?;
        let service_tier = validate_optional_service_tier(object.get("serviceTier"))?;
        let model_protocol = match object.get("protocol") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.trim().is_empty() => None,
            Some(value) => Some(normalize_protocol(Some(value))?),
        };
        let model_edit_style = validate_optional_images_edit_style(object.get("imagesEditStyle"))?;
        // 能力位覆盖（可选；校验见 validate_capabilities）—— 它是整表替换里
        // **必须原样带回**的字段：前端草稿漏了它，用户填过的能力就会被一次
        // 「切开关」的提交顺手清掉。
        let capabilities = validate_capabilities(object.get("capabilities"), position + 1)?;
        let enabled = match object.get("enabled") {
            None => true,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err(format!("models 第 {} 项的 enabled 必须是布尔值", position + 1)),
        };
        let duplicated = entries.iter().any(|known| {
            known
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|text| text.eq_ignore_ascii_case(id))
        });
        if duplicated {
            return Err(format!("模型 ID「{id}」已存在，请勿重复登记"));
        }
        let mut entry = json!({
            "id": id,
            "enabled": enabled,
            "reasoning": reasoning,
        });
        if let Some(service_tier) = service_tier {
            if let Some(map) = entry.as_object_mut() {
                map.insert("serviceTier".to_string(), Value::String(service_tier));
            }
        }
        if let Some(protocol) = model_protocol {
            if let Some(map) = entry.as_object_mut() {
                map.insert("protocol".to_string(), Value::String(protocol));
            }
        }
        if let Some(edit_style) = model_edit_style {
            if let Some(map) = entry.as_object_mut() {
                map.insert("imagesEditStyle".to_string(), Value::String(edit_style));
            }
        }
        if let Some(capabilities) = capabilities {
            if let Some(map) = entry.as_object_mut() {
                map.insert("capabilities".to_string(), Value::Object(capabilities));
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// 同一 (alias, target) 不重复登记；同名的不同 target 可以保存，但只允许启用一条。
fn validate_mapping_entries(raw: &[Value]) -> Result<Vec<Value>, String> {
    let mut entries: Vec<Value> = Vec::new();
    for (position, item) in raw.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(format!("mappings 第 {} 项必须是对象", position + 1));
        };
        let alias = object
            .get("alias")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let target = object
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if alias.is_empty() {
            return Err(format!("mappings 第 {} 项缺少映射名（alias）", position + 1));
        }
        if alias.chars().count() > MAX_ALIAS_CHARS {
            return Err(format!("映射名过长（最多 {MAX_ALIAS_CHARS} 个字符）"));
        }
        if target.is_empty() {
            return Err(format!("mappings 第 {} 项缺少目标上游模型（target）", position + 1));
        }
        if target.chars().count() > MAX_MODEL_ID_CHARS {
            return Err(format!(
                "目标上游模型过长（最多 {MAX_MODEL_ID_CHARS} 个字符）"
            ));
        }
        let reasoning = validate_reasoning(object.get("reasoning"))?;
        let service_tier = validate_optional_service_tier(object.get("serviceTier"))?;
        let enabled = match object.get("enabled") {
            None => true,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err(format!("mappings 第 {} 项的 enabled 必须是布尔值", position + 1)),
        };
        let duplicated = entries.iter().any(|known| {
            known.get("alias").and_then(Value::as_str)
                .is_some_and(|text| text.eq_ignore_ascii_case(alias))
                && known.get("target").and_then(Value::as_str)
                    .is_some_and(|text| text.eq_ignore_ascii_case(target))
        });
        if duplicated {
            return Err(format!("映射「{alias} → {target}」已存在，请勿重复添加"));
        }
        let mut entry = json!({
            "alias": alias,
            "target": target,
            "enabled": enabled,
            "reasoning": reasoning,
        });
        if let Some(service_tier) = service_tier {
            if let Some(map) = entry.as_object_mut() {
                map.insert("serviceTier".to_string(), Value::String(service_tier));
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// 能力位覆盖（`capabilities`）的可选校验：必须是对象，键名与值都要合法
/// （判定在 `core::capability`，与内置家那层覆盖同一套）。非法时报错而不是
/// 静默丢弃 —— 与 `reasoning` 同一取向：写入前拦下，不留一条读回来会被
/// 归一丢掉的脏数据。
///
/// 返回**归一后的稀疏表**；缺省 / null / 归一后为空都返回 `None`
/// （调用方不落键，见 `model_entries_of`）。
fn validate_capabilities(value: Option<&Value>, position: usize) -> Result<Option<Map<String, Value>>, String> {
    let Some(value) = value.filter(|item| !item.is_null()) else {
        return Ok(None);
    };
    let Some(object) = value.as_object() else {
        return Err(format!("models 第 {position} 项的 capabilities 必须是对象"));
    };
    for (key, item) in object {
        if !capability::is_override_key(key) {
            return Err(format!("models 第 {position} 项的能力字段不存在: {key}"));
        }
        if capability::normalize_value(key, item).is_none() {
            return Err(format!(
                "models 第 {position} 项的能力字段 {key} 取值非法（token 键要 1~1 亿的正整数，能力开关要布尔，reasoningLevels 要合法档位字符串数组）"
            ));
        }
    }
    let normalized = capability::normalize_object(Some(value));
    Ok((!normalized.is_empty()).then_some(normalized))
}

/// 自定义模型/映射 `serviceTier` 归一化：仅放行 `priority`（兼容 `fast`）与 `ultrafast`。
fn normalize_custom_service_tier_str(raw: &str) -> Option<&'static str> {
    crate::server::core::service_tier::normalize(raw)
        .filter(|tier| matches!(*tier, "priority" | "ultrafast"))
}

/// serviceTier 绑定校验：缺省/null/空串 → None（不注入）；仅接受 fast/priority/ultrafast。
fn validate_optional_service_tier(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            normalize_custom_service_tier_str(trimmed)
                .map(|tier| Some(tier.to_string()))
                .ok_or_else(|| "serviceTier 只支持 fast、priority 或 ultrafast（留空表示不注入）".to_string())
        }
        Some(_) => Err("serviceTier 必须是字符串或 null".to_string()),
    }
}

/// reasoning 绑定校验：缺省/空 → 空串（无绑定）；给了就必须是字符串且 ≤32 字符。
fn validate_reasoning(value: Option<&Value>) -> Result<String, String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.chars().count() > MAX_REASONING_CHARS {
                return Err(format!(
                    "思考等级过长（最多 {MAX_REASONING_CHARS} 个字符）"
                ));
            }
            Ok(text.to_string())
        }
        Some(_) => Err("reasoning 必须是字符串或 null".to_string()),
    }
}

/// 生成新的 provider id：`custom-` + 12 位小写十六进制。
///
/// 6 字节随机源取自 `getrandom`（依赖已在 Cargo.toml；altcha / access 等模块
/// 同款用法）。**不用时间戳或计数器**：卸载重装、同一毫秒内并发添加、从
/// 备份恢复配置这三种场景下，时间戳都可能撞号，而撞号的后果是两条配置互相
/// 认成对方（`get` 按 id 单条匹配）—— 用了随机源则碰撞概率可以忽略。
///
/// 随机源失败时如实报错（返回 Err）：宁可让用户重试一次添加，也不落一条
/// id 靠时间戳兜底的记录 —— 那正是本函数刻意避开的形态。
fn new_provider_id() -> Result<String, String> {
    let mut bytes = [0u8; 6];
    getrandom::getrandom(&mut bytes)
        .map_err(|_| "无法生成安全的随机 id（系统随机源不可用），请重试".to_string())?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{ID_PREFIX}{hex}"))
}

/// 展示名校验：trim 后 1~64 字符（按字符数，不是字节数 —— 中文名一样受 64 限制）。
fn normalize_name(value: Option<&Value>) -> Result<String, String> {
    let name = value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if name.is_empty() {
        return Err("缺少提供商名称".to_string());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("提供商名称过长（最多 {MAX_NAME_CHARS} 个字符）"));
    }
    Ok(name.to_string())
}

/// 协议校验：必须是 [`PROTOCOLS`] 三选一。
fn normalize_protocol(value: Option<&Value>) -> Result<String, String> {
    let protocol = value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !valid_protocol(protocol) {
        return Err(format!(
            "协议必须是以下之一: {}",
            PROTOCOLS.join(" / ")
        ));
    }
    Ok(protocol.to_string())
}

/// 协议是否合法（不分配、不报错的纯判据；`item_of` 的读取容错也用它）
fn valid_protocol(protocol: &str) -> bool {
    PROTOCOLS.iter().any(|known| *known == protocol)
}

/// baseUrl 校验与规范化：必须是 http/https URL，去首尾空白并**去掉末尾斜杠**。
///
/// 用 `url::Url` 解析而不是字符串前缀检查：后者放得进 `https://` 这种空 host、
/// 含空格、或带 schema 以外内容的形态，而它们的失败时刻会推迟到转发时
/// （400/超时/被上游拒），排查成本比在这里拒掉高得多。
/// `Url::parse` 对「只有协议头没有 host」的形态会直接报错，所以解析成功即
/// host 非空；`as_str()` 对空路径的 URL 会补一个 `/`（`https://a.com` →
/// `https://a.com/`），末尾统一 `trim_end_matches('/')` 归一 —— 用户填不填
/// 尾斜杠落盘后都是同一个值。其余部分（大小写、查询串、端口）保留原样。
///
/// `pub`：账号记录上的 `baseUrl` **覆盖项**（`custom_accounts` 写入）走同一套
/// 校验 —— 覆盖值与提供商默认值最终都被转发层消费，两处各写一套迟早分叉。
pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("缺少 baseUrl".to_string());
    }
    let parsed = url::Url::parse(raw).map_err(|error| format!("baseUrl 不是合法的 URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("baseUrl 必须以 http:// 或 https:// 开头".to_string());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// OpenCode Zen 免费档的**旧端点**：2026-10 起打它一律 403 `FreeTierError`
/// （实测，见 `providers::custom::emulation` 的模块头）。
pub const LEGACY_OPENCODE_BASE_URL: &str = "https://opencode.ai/zen/v1";

/// OpenCode Zen 免费档的**当前端点**（旧端点已废弃，见上）。
pub const OPENCODE_BASE_URL: &str = "https://opencode.ai/inference/v1";

/// OpenCode **Go**（订阅制）的端点。它与免费档的要求**不同**：免费档要「伪装成
/// 官方客户端」（四会话头 + 工具对 + 匿名凭证），Go 只要客户端**带一个稳定的
/// 会话头**——上游文档 `docs/go/#where-can-i-use-it` 的公开路由要求（「Send a
/// stable session ID in `x-opencode-session` for each conversation」），缺了直接
/// `400 MissingSessionID`（实测：这道检查在鉴权之前，且只看在场、不校验形状）。
/// 两面的要求不同，转发侧按端点分派，见 `providers::custom::emulation`。
pub const OPENCODE_GO_BASE_URL: &str = "https://opencode.ai/zen/go/v1";

/// 这条记录的 baseUrl 是否逐字命中 OpenCode Go 端点（忽略末尾斜杠与 ASCII 大小写）。
///
/// 与 [`migrate_base_url`] 同一口径的**精确匹配**：只有官方那个端点走 Go 面的
/// 特殊处理，用户自建的中转/代理地址一概不碰（那类地址背后是什么取决于中转
/// 自己，网关不该替它猜）。
pub fn is_opencode_go_endpoint(base_url: &str) -> bool {
    base_url
        .trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(OPENCODE_GO_BASE_URL)
}

/// 这条（提供商, 账号）组合是不是 **OpenCode Zen 免费档** —— 出网「轮询」档
/// 唯一允许的对象。
///
/// 判据两条：
///   1. 提供商记录开着客户端形态伪装（`clientEmulation == "opencode"`）。这与
///      `providers::custom::forward` 判定「这家要走 OpenCode 免费档的那套补齐」
///      是**同一个开关**：VPN 无 Key、按 IP 限流、429 只管这个 IP 的免费额度，
///      都是这一档的事实。预置卡「OpenCode Zen」就是靠它落库的；
///   2. 最终 baseUrl 不是 Go 面端点。OpenCode **Go** 是订阅制（按 Key / 订阅
///      额度计费），同域不同档，轮换出口对它没有意义 —— 用户手工把伪装开关
///      开在 Go 记录上时不该被放行（`is_opencode_go_endpoint` 是既有的端点
///      判据，转发侧也用它分派两套补齐行为）。
///
/// `base_url_override` 是**账号**上的覆盖项（None / 空 = 未覆盖，回落提供商
/// 的 baseUrl）：两层的值都可能指着 Go 端点，只看提供商那一层会漏掉
/// 「提供商填 Zen、账号覆盖成 Go」这种组合。
pub fn is_opencode_zen_account(provider_id: &str, base_url_override: Option<&str>) -> bool {
    let Some(provider) = get(provider_id) else {
        return false;
    };
    let emulation = provider
        .get("clientEmulation")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !emulation.eq_ignore_ascii_case(CLIENT_EMULATION_OPENCODE) {
        return false;
    }
    let base_url = base_url_override
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            provider
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    // baseUrl 也要过读侧迁移：存量记录里可能还写着旧端点（/zen/v1），
    // 它是免费档的旧入口 —— 漏了这一步会把「旧端点的 Zen 账号」判成非 Zen
    let base_url = migrate_base_url(&base_url, true);
    !base_url.trim().is_empty() && !is_opencode_go_endpoint(&base_url)
}

/// 读侧迁移：把**逐字等于旧端点**的 baseUrl 改写成当前端点。
///
/// 为什么在读侧做而不是写一条一次性迁移：旧端点是免费档的入口，2026-10 起打它
/// 一律 403；存量记录里有两处可能还指着它 —— 预置卡早先写进提供商记录的，
/// 以及用户在**账号**上覆盖的（那条由 `forward` 在解析完最终 baseUrl 后再过一次
/// 本函数）。读侧改写让老记录不改盘、不迁移也能立刻恢复可用，新写的记录本来就
/// 用新端点。
///
/// `is_opencode` 是**显式开关**（调用方传记录的 `clientEmulation`）：只对
/// 「按 OpenCode 客户端形状伪装」的记录动手，别家填了同名字符串也不改 ——
/// 与 `client_emulation` 整体的 opt-in 取向一致。
pub fn migrate_base_url(raw: &str, is_opencode: bool) -> String {
    let text = raw.trim();
    if is_opencode && text.trim_end_matches('/').eq_ignore_ascii_case(LEGACY_OPENCODE_BASE_URL) {
        return OPENCODE_BASE_URL.to_string();
    }
    text.to_string()
}

// ── per-provider 特判字段的写侧校验（create / update 共用）────────
//
// 与读侧（url_suffix_of / headers_of / tool_type_of）的分工：读侧面向「盘上
// 的数据」—— 容错归一，坏值按缺省丢弃（导入不该被一条畸形后缀整条挡住）；
// 写侧面向「用户的输入」—— 非法值明确报错。非法值静默忽略等于「保存成功但
// 没生效」，比一条 400 难排查得多（与 update 的既有取向一致）。

/// urlSuffix：空 = 无特判；非空必须是 `?` 开头、无空白、不超过
/// [`MAX_URL_SUFFIX_CHARS`] 的查询串（如 `?beta=true`）。转发时原样追加到
/// 出站 URL 末尾（GLM / MiniMax 的 Claude 兼容端点要求 `?beta=true`）。
fn validate_url_suffix(value: Option<&Value>) -> Result<String, String> {
    let Some(value) = value else { return Ok(String::new()) };
    let text = value.as_str().unwrap_or("").trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if !text.starts_with('?') {
        return Err("urlSuffix 必须是以 ? 开头的查询串（如 ?beta=true）".to_string());
    }
    if text.chars().any(char::is_whitespace) || text.chars().count() > MAX_URL_SUFFIX_CHARS {
        return Err(format!(
            "urlSuffix 不能包含空白且最多 {MAX_URL_SUFFIX_CHARS} 个字符"
        ));
    }
    Ok(text.to_string())
}

/// 静态额外头：JSON 对象 `{"头名": "值"}`。键 / 值都须是非空字符串（去首尾
/// 空白），头名不含冒号，条数不超过 [`MAX_HEADER_ENTRIES`]。转发时按名合并到
/// 默认头上 —— **同名的默认头被覆盖**（包括 Authorization / x-api-key：那是
/// 「换一种鉴权方式」的高级用法，覆盖后默认凭证头不再发出，由使用者负责）。
fn validate_headers(value: Option<&Value>) -> Result<Map<String, Value>, String> {
    let Some(value) = value else { return Ok(Map::new()) };
    if value.is_null() {
        return Ok(Map::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "headers 必须是 JSON 对象（{\"头名\": \"值\"}）".to_string())?;
    if object.len() > MAX_HEADER_ENTRIES {
        return Err(format!("headers 最多 {MAX_HEADER_ENTRIES} 条"));
    }
    let mut out = Map::new();
    for (key, value) in object {
        let key = key.trim();
        let value_text = value
            .as_str()
            .ok_or_else(|| format!("headers 的头「{key}」的值必须是字符串"))?
            .trim();
        if key.is_empty() || value_text.is_empty() {
            return Err("headers 的头名与值都必须是非空字符串".to_string());
        }
        if key.contains(':') || key.chars().any(char::is_whitespace) || has_header_control_chars(key) {
            return Err(format!("headers 的头名「{key}」不是合法的头名（不能含空白、冒号或控制字符）"));
        }
        if has_header_control_chars(value_text) {
            return Err(format!("headers 的头「{key}」的值不能包含换行或控制字符"));
        }
        if is_forbidden_header_name(key) {
            return Err(format!("headers 不允许覆盖传输头「{key}」"));
        }
        if key.chars().count() > MAX_HEADER_NAME_CHARS {
            return Err(format!("headers 的头名最长 {MAX_HEADER_NAME_CHARS} 个字符"));
        }
        if value_text.chars().count() > MAX_HEADER_VALUE_CHARS {
            return Err(format!("headers 的值最长 {MAX_HEADER_VALUE_CHARS} 个字符"));
        }
        if out.keys().any(|existing| existing.eq_ignore_ascii_case(key)) {
            return Err(format!("headers 包含重复的头名「{key}」（请求头名不区分大小写）"));
        }
        out.insert(key.to_string(), Value::String(value_text.to_string()));
    }
    Ok(out)
}

/// 自定义请求体字段：JSON 对象 `{"字段名": 值}`，转发时合并到出站请求体顶层。
///
/// 允许任意合法 JSON 值（字符串、数字、布尔、数组、嵌套对象、null），但禁止改写
/// `model`、`stream` 与 `_wb_*` 网关内部字段，并限制字段数、嵌套深度与总字节数。
fn validate_extra_body(value: Option<&Value>) -> Result<Map<String, Value>, String> {
    let Some(value) = value else { return Ok(Map::new()) };
    if value.is_null() {
        return Ok(Map::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "extraBody 必须是 JSON 对象（{\"字段名\": 值}）".to_string())?;
    if object.len() > MAX_EXTRA_BODY_ENTRIES {
        return Err(format!("extraBody 最多包含 {MAX_EXTRA_BODY_ENTRIES} 个顶层字段"));
    }
    let mut out = Map::new();
    for (raw_key, val) in object {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err("extraBody 的字段名不能为空".to_string());
        }
        if key.chars().any(char::is_control) {
            return Err(format!("extraBody 的字段名「{key}」不能包含控制字符"));
        }
        if key.chars().count() > MAX_EXTRA_BODY_KEY_CHARS {
            return Err(format!("extraBody 的字段名最长 {MAX_EXTRA_BODY_KEY_CHARS} 个字符"));
        }
        if is_protected_extra_body_key(key) {
            return Err(format!(
                "extraBody 不允许修改受保护字段「{key}」（model、stream 与 _wb_* 由网关统一管理）"
            ));
        }
        if out.contains_key(key) {
            return Err(format!("extraBody 包含重复字段名「{key}」"));
        }
        if json_depth(val) > MAX_EXTRA_BODY_DEPTH {
            return Err(format!(
                "extraBody 字段「{key}」嵌套层级超过上限（最多 {MAX_EXTRA_BODY_DEPTH} 层）"
            ));
        }
        out.insert(key.to_string(), val.clone());
    }
    let serialized_len = serde_json::to_string(&Value::Object(out.clone()))
        .map(|text| text.len())
        .unwrap_or(usize::MAX);
    if serialized_len > MAX_EXTRA_BODY_JSON_BYTES {
        return Err(format!(
            "extraBody 序列化后不能超过 {} KB",
            MAX_EXTRA_BODY_JSON_BYTES / 1024
        ));
    }
    Ok(out)
}

/// 自定义请求体注入模式：缺省或空串为 `default`（缺省补充）；`override` 为强制覆盖。
fn validate_extra_body_mode(value: Option<&Value>) -> Result<String, String> {
    let Some(value) = value else {
        return Ok(EXTRA_BODY_MODE_DEFAULT.to_string());
    };
    if value.is_null() {
        return Ok(EXTRA_BODY_MODE_DEFAULT.to_string());
    }
    let text = value
        .as_str()
        .ok_or_else(|| "extraBodyMode 必须是字符串（\"default\" 或 \"override\"）".to_string())?
        .trim();
    if text.is_empty() || text.eq_ignore_ascii_case(EXTRA_BODY_MODE_DEFAULT) {
        return Ok(EXTRA_BODY_MODE_DEFAULT.to_string());
    }
    if text.eq_ignore_ascii_case(EXTRA_BODY_MODE_OVERRIDE) {
        return Ok(EXTRA_BODY_MODE_OVERRIDE.to_string());
    }
    Err("extraBodyMode 只支持 \"default\"（缺省补充）或 \"override\"（强制覆盖）".to_string())
}

/// 工具 type 补齐：空 = 默认（无 type）；`custom` = 发 anthropic 上游时给每个
/// 工具补 `type: "custom"`。其余值一律拒绝 —— 这是请求体修正的开关，不是
/// 自由字段，拼错的值等于静默改变转发行为。
fn validate_tool_type(value: Option<&Value>) -> Result<String, String> {
    let Some(value) = value else { return Ok(String::new()) };
    let text = value.as_str().unwrap_or("").trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if text.eq_ignore_ascii_case(TOOL_TYPE_CUSTOM) {
        return Ok(TOOL_TYPE_CUSTOM.to_string());
    }
    Err("anthropicToolType 只支持 \"custom\"（留空表示不补 type）".to_string())
}

fn validate_images_edit_style(
    value: Option<&Value>,
    create_context: Option<(&str, &str)>,
) -> Result<String, String> {
    let default_style = create_context
        .map(|(preset_key, base_url)| default_images_edit_style_for(preset_key, base_url))
        .unwrap_or(IMAGES_EDIT_STYLE_MULTIPART);
    let Some(value) = value else {
        return Ok(default_style.to_string());
    };
    if value.is_null() {
        return Ok(default_style.to_string());
    }
    let text = value
        .as_str()
        .ok_or_else(|| "imagesEditStyle 必须是字符串（\"multipart\" 或 \"json\"）".to_string())?
        .trim();
    if text.is_empty() {
        return Ok(IMAGES_EDIT_STYLE_MULTIPART.to_string());
    }
    normalize_images_edit_style_str(text)
        .map(str::to_string)
        .ok_or_else(|| "imagesEditStyle 只支持 \"multipart\"（表单上传）或 \"json\"（纯 JSON）".to_string())
}

fn validate_optional_images_edit_style(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let text = value
        .as_str()
        .ok_or_else(|| "模型的 imagesEditStyle 必须是字符串或 null".to_string())?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    normalize_images_edit_style_str(text)
        .map(|style| Some(style.to_string()))
        .ok_or_else(|| "模型的 imagesEditStyle 只支持 \"multipart\" 或 \"json\"".to_string())
}

fn validate_strip_assistant_reasoning(value: Option<&Value>) -> Result<bool, String> {
    value.map(|value| value.as_bool().ok_or_else(|| "stripAssistantReasoning 必须是布尔值".to_string())).unwrap_or(Ok(false))
}

/// 客户端形态伪装：空 = 不伪装；`opencode` = 按 OpenCode 官方 CLI 的形状补齐
/// 请求（见 `providers::custom::emulation`）。其余值一律拒绝 —— 与
/// `validate_tool_type` 同一理由：它是请求体修正的开关，拼错等于静默改变
/// 转发行为（而且这里改的是**请求体内容**，后果比一个头更重）。
fn validate_client_emulation(value: Option<&Value>) -> Result<String, String> {
    let Some(value) = value else { return Ok(String::new()) };
    let text = value.as_str().unwrap_or("").trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if text.eq_ignore_ascii_case(CLIENT_EMULATION_OPENCODE) {
        return Ok(CLIENT_EMULATION_OPENCODE.to_string());
    }
    Err(format!(
        "clientEmulation 只支持 \"{CLIENT_EMULATION_OPENCODE}\"（留空表示不伪装上游客户端）"
    ))
}

/// 余额查询方案：空 = 这一家不查余额（手工新建的家）；非空必须是六个合法值
/// 之一（见 [`BALANCE_SCHEMES`]）。其余值一律拒绝 —— 与 `validate_tool_type`
/// 同一理由：方案决定**打哪个上游接口、带哪份凭证**，拼错的值等于把余额查到
/// 别的接口上去。
///
/// 这个键由预置卡片提交（`ui/preset-providers.js` 的 `balance.scheme`），
/// 界面不给用户手选（方案是「这一家是谁」的派生事实）。
fn validate_balance_scheme(value: Option<&Value>) -> Result<String, String> {
    let Some(value) = value else { return Ok(String::new()) };
    let text = value.as_str().unwrap_or("").trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if let Some(scheme) = BALANCE_SCHEMES.iter().find(|scheme| **scheme == text) {
        return Ok((*scheme).to_string());
    }
    Err(format!(
        "balanceScheme 只支持 {}（留空表示不查询余额）",
        BALANCE_SCHEMES.join(" / ")
    ))
}

#[cfg(test)]
mod model_response_error_tests {
    use super::*;

    fn evidence(message: String) -> (String, Value) {
        let (summary, encoded) = message.split_once(MODEL_UPSTREAM_RESPONSE_MARKER).unwrap();
        (summary.to_owned(), serde_json::from_str(encoded).unwrap())
    }

    #[test]
    fn keeps_response_separate_and_redacts_credentials() {
        let headers = Map::from_iter([("x-api-key".to_string(), json!("header_secret_123"))]);
        let body = "{\"message\":\"key_test_123 header_secret_123\"}";
        let (summary, value) = evidence(with_model_upstream_response(
            "upstream request failed; key_test_123", body, 401, "application/json", "key_test_123", &headers, false, true,
        ));
        assert!(summary.starts_with("upstream request failed; "));
        assert!(!summary.contains("key_test_123"));
        assert!(summary.contains("[已脱敏]"));
        assert_eq!(value["status"], 401);
        assert_eq!(value["contentType"], "application/json");
        assert_eq!(value["bodyBytes"], body.len());
        assert!(!value["truncated"].as_bool().unwrap());
        assert!(value["body"].as_str().unwrap().contains("[已脱敏]"));
        assert!(!value["body"].as_str().unwrap().contains("key_test_123"));
        assert!(!value["body"].as_str().unwrap().contains("header_secret_123"));
    }

    #[test]
    fn caps_large_response_without_splitting_utf8() {
        let body = "模型接口错误。".repeat(MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        let (_, value) = evidence(with_model_upstream_response(
            "upstream failed", &body, 502, "text/html", "", &Map::new(), false, true,
        ));
        let shown = value["body"].as_str().unwrap();
        assert!(shown.len() <= MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert!(body.starts_with(shown));
        assert!(value["truncated"].as_bool().unwrap());
        assert_eq!(value["bodyBytes"], body.len());
    }

    #[test]
    fn keeps_exact_cap_without_dropping_last_byte() {
        let exact = "a".repeat(MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        let (_, exact_value) = evidence(with_model_upstream_response(
            "upstream failed", &exact, 502, "application/json", "", &Map::new(), true, true,
        ));
        assert_eq!(exact_value["body"].as_str().unwrap().len(), MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert!(exact_value["truncated"].as_bool().unwrap());

        let over = "b".repeat(MAX_MODEL_UPSTREAM_RESPONSE_BYTES + 100);
        let (_, over_value) = evidence(with_model_upstream_response(
            "upstream failed", &over, 502, "application/json", "", &Map::new(), false, true,
        ));
        assert_eq!(over_value["body"].as_str().unwrap().len(), MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert!(over_value["truncated"].as_bool().unwrap());
        assert_eq!(over_value["bodyBytes"], over.len());
    }

    async fn spawn_mock_http_server(
        head: String,
        body: Vec<u8>,
        declared_content_length: Option<usize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req_buf = Vec::with_capacity(1024);
            let mut chunk = [0u8; 1024];
            loop {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        req_buf.extend_from_slice(&chunk[..n]);
                        if req_buf.windows(4).any(|w| w == b"\r\n\r\n") || req_buf.len() >= 8192 {
                            break;
                        }
                    }
                }
            }
            let content_length = declared_content_length.unwrap_or(body.len());
            let response_head = format!(
                "{head}\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response_head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        });
        (format!("http://{addr}/v1"), handle)
    }

    #[tokio::test]
    async fn parses_large_2xx_model_catalog_beyond_diagnostic_cap() {
        let padding = "x".repeat(1200);
        let data: Vec<Value> = (0..50)
            .map(|i| json!({ "id": format!("model-{i:02}"), "description": padding }))
            .collect();
        let body = serde_json::to_vec(&json!({ "object": "list", "data": data })).unwrap();
        assert!(body.len() > 60_000);
        let (base_url, server) = spawn_mock_http_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_string(),
            body,
            None,
        )
        .await;
        let ids = fetch_upstream_models_with_params(
            PROTOCOL_CHAT_COMPLETIONS,
            &base_url,
            "sk-test-large",
            &Map::new(),
            "",
            None,
            false,
        )
        .await
        .expect("large 2xx model catalog should parse cleanly");
        server.await.unwrap();
        assert_eq!(ids.len(), 50);
        assert_eq!(ids[0], "model-00");
        assert_eq!(ids[49], "model-49");
    }

    #[tokio::test]
    async fn caps_invalid_large_2xx_diagnostic_and_redacts_key() {
        let secret = "sk-redact-me-2xx";
        let body = format!("{{\"broken\":\"{secret}-{}\"", "z".repeat(32 * 1024));
        let body_len = body.len();
        let (base_url, server) = spawn_mock_http_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_string(),
            body.into_bytes(),
            None,
        )
        .await;
        let err = fetch_upstream_models_with_params(
            PROTOCOL_CHAT_COMPLETIONS,
            &base_url,
            secret,
            &Map::new(),
            "",
            None,
            false,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        let (summary, value) = evidence(err);
        assert!(summary.contains("上游响应不是合法 JSON"));
        assert_eq!(value["status"], 200);
        assert_eq!(value["bodyBytes"], body_len);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["complete"], true);
        let shown = value["body"].as_str().unwrap();
        assert!(shown.len() <= MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert!(shown.contains("[已脱敏]"));
        assert!(!shown.contains(secret));
    }

    #[tokio::test]
    async fn caps_non_2xx_error_read_at_16kb() {
        let body = "E".repeat(40 * 1024);
        let (base_url, server) = spawn_mock_http_server(
            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain".to_string(),
            body.into_bytes(),
            None,
        )
        .await;
        let err = fetch_upstream_models_with_params(
            PROTOCOL_CHAT_COMPLETIONS,
            &base_url,
            "sk-test-502",
            &Map::new(),
            "",
            None,
            false,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        let (_, value) = evidence(err);
        assert_eq!(value["status"], 502);
        assert_eq!(value["bodyBytes"], MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert_eq!(value["body"].as_str().unwrap().len(), MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["complete"], true);
    }

    #[tokio::test]
    async fn rejects_2xx_response_exceeding_model_list_limit() {
        let body = format!("{{\"data\":[{{\"id\":\"{}\"}}]}}", "m".repeat(32 * 1024));
        let (base_url, server) = spawn_mock_http_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_string(),
            body.into_bytes(),
            None,
        )
        .await;
        let err = fetch_upstream_models_with_limits(
            PROTOCOL_CHAT_COMPLETIONS,
            &base_url,
            "sk-test-limit",
            &Map::new(),
            "",
            None,
            false,
            24 * 1024,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        let (summary, value) = evidence(err);
        assert!(summary.contains("上游模型列表响应过大"));
        assert!(summary.contains("24576 字节"));
        assert_eq!(value["status"], 200);
        assert_eq!(value["bodyBytes"], 24 * 1024);
        assert_eq!(value["body"].as_str().unwrap().len(), MAX_MODEL_UPSTREAM_RESPONSE_BYTES);
        assert_eq!(value["truncated"], true);
        assert_eq!(value["complete"], true);
    }

    #[tokio::test]
    async fn reports_incomplete_2xx_response_on_connection_drop() {
        let body = b"{\"data\":[{\"id\":\"partial".to_vec();
        let (base_url, server) = spawn_mock_http_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_string(),
            body,
            Some(40_000),
        )
        .await;
        let err = fetch_upstream_models_with_params(
            PROTOCOL_CHAT_COMPLETIONS,
            &base_url,
            "sk-test-drop",
            &Map::new(),
            "",
            None,
            false,
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        let (summary, value) = evidence(err);
        assert!(summary.contains("读取上游响应中断"));
        assert_eq!(value["status"], 200);
        assert_eq!(value["complete"], false);
    }
}

#[cfg(test)]
mod reasoning_compat_tests {
    use super::*;

    #[test]
    fn reasoning_compat_option_defaults_off_and_requires_boolean() {
        assert!(!validate_strip_assistant_reasoning(None).unwrap());
        assert!(validate_strip_assistant_reasoning(Some(&json!(true))).unwrap());
        assert!(!validate_strip_assistant_reasoning(Some(&json!(false))).unwrap());
        for value in [json!("true"), json!(1), Value::Null] {
            assert!(validate_strip_assistant_reasoning(Some(&value)).is_err());
        }
        assert_eq!(item_of(&Map::new())["stripAssistantReasoning"], false);
        assert_eq!(item_of(json!({"stripAssistantReasoning":true}).as_object().unwrap())["stripAssistantReasoning"], true);
    }

    #[test]
    fn gemini_protocol_is_valid_and_not_auto_inferred_as_openai_embeddings() {
        assert!(valid_protocol(PROTOCOL_GEMINI));
        let provider = json!({
            "protocol": PROTOCOL_GEMINI,
            "baseUrl": "https://generativelanguage.googleapis.com"
        });
        assert_eq!(infer_preset_model_protocol(&provider, "text-embedding-004"), None);
        assert_eq!(infer_preset_model_protocol(&provider, "gemini-embedding-001"), None);
        assert_eq!(infer_preset_model_protocol(&provider, "gemini-2.5-pro"), None);
    }

    #[test]
    fn zhipu_balance_scheme_resolves_coding_endpoints_and_respects_explicit_empty() {
        let legacy_cn_coding = json!({
            "baseUrl": "https://open.bigmodel.cn/api/coding/paas/v4",
            "balanceScheme": "zhipu"
        });
        assert_eq!(
            item_of(legacy_cn_coding.as_object().unwrap())["balanceScheme"],
            json!("zhipu_coding")
        );

        let cn_anthropic = json!({
            "baseUrl": "https://open.bigmodel.cn/api/anthropic",
            "balanceScheme": "zhipu"
        });
        assert_eq!(
            item_of(cn_anthropic.as_object().unwrap())["balanceScheme"],
            json!("zhipu_coding")
        );

        let zai_coding = json!({
            "baseUrl": "https://api.z.ai/api/anthropic",
            "balanceScheme": "zhipu_zai"
        });
        assert_eq!(
            item_of(zai_coding.as_object().unwrap())["balanceScheme"],
            json!("zhipu_zai_coding")
        );

        let cn_payg = json!({
            "baseUrl": "https://open.bigmodel.cn/api/paas/v4",
            "balanceScheme": "zhipu_coding"
        });
        assert_eq!(
            item_of(cn_payg.as_object().unwrap())["balanceScheme"],
            json!("zhipu")
        );

        let explicitly_disabled = json!({
            "baseUrl": "https://open.bigmodel.cn/api/coding/paas/v4",
            "balanceScheme": ""
        });
        assert_eq!(
            item_of(explicitly_disabled.as_object().unwrap())["balanceScheme"],
            json!("")
        );

        let pre_scheme_record = json!({
            "baseUrl": "https://open.bigmodel.cn/api/coding/paas/v4"
        });
        assert_eq!(
            item_of(pre_scheme_record.as_object().unwrap())["balanceScheme"],
            json!("zhipu_coding")
        );
    }

    #[test]
    fn kimi_code_balance_scheme_infers_coding_endpoints_only() {
        let preset = json!({ "baseUrl": "https://api.kimi.com/coding" });
        assert_eq!(
            item_of(preset.as_object().unwrap())["balanceScheme"],
            json!("kimi_code")
        );
        let with_v1 = json!({ "baseUrl": "https://api.kimi.com/coding/v1" });
        assert_eq!(
            item_of(with_v1.as_object().unwrap())["balanceScheme"],
            json!("kimi_code")
        );
        // 同域非 coding 路径不猜
        let api_root = json!({ "baseUrl": "https://api.kimi.com/v1" });
        assert_eq!(
            item_of(api_root.as_object().unwrap())["balanceScheme"],
            json!("")
        );
        // Moonshot 开放平台不在本方案内
        let moonshot = json!({ "baseUrl": "https://api.moonshot.cn/v1" });
        assert_eq!(
            item_of(moonshot.as_object().unwrap())["balanceScheme"],
            json!("")
        );
        // 显式空串仍尊重用户选择
        let disabled = json!({
            "baseUrl": "https://api.kimi.com/coding",
            "balanceScheme": ""
        });
        assert_eq!(
            item_of(disabled.as_object().unwrap())["balanceScheme"],
            json!("")
        );
    }

    #[test]
    fn headers_round_trip_supports_object_and_array_and_rejects_invalid() {
        let record = json!({
            "id": "custom-abcdef012345",
            "headers": {
                "Anthropic-Beta": "prompt-caching-2024-07-31",
                "X-Custom-Tenant": "team-a"
            }
        });
        let normalized = item_of(record.as_object().unwrap());
        assert_eq!(
            normalized["headers"],
            json!({
                "Anthropic-Beta": "prompt-caching-2024-07-31",
                "X-Custom-Tenant": "team-a"
            })
        );

        let legacy_array = json!([
            {"name": "X-Foo", "value": "1"},
            {"name": "x-foo", "value": "2"},
            {"name": "Host", "value": "evil.example"}
        ]);
        assert_eq!(headers_of(Some(&legacy_array)), serde_json::from_value::<Map<String, Value>>(json!({"x-foo": "2"})).unwrap());

        assert!(validate_headers(Some(&json!({"Host": "evil.example"}))).is_err());
        assert!(validate_headers(Some(&json!({"Content-Length": "12"}))).is_err());
        assert!(validate_headers(Some(&json!({"X-Bad": "a\r\nb"}))).is_err());
        assert!(validate_headers(Some(&json!({"X-Dup": "1", "x-dup": "2"}))).is_err());
        assert_eq!(
            validate_headers(Some(&json!({"X-Title": "Agent2API"}))).unwrap(),
            serde_json::from_value::<Map<String, Value>>(json!({"X-Title": "Agent2API"})).unwrap()
        );
    }

    #[test]
    fn extra_body_and_mode_validation_and_normalization() {
        let valid = json!({
            "safety_identifier": "usr_9f81c2a0",
            "service_tier": "priority",
            "provider": { "order": ["Together"], "allow_fallbacks": false }
        });
        assert_eq!(
            validate_extra_body(Some(&valid)).unwrap(),
            valid.as_object().unwrap().clone()
        );
        assert_eq!(validate_extra_body(None).unwrap(), Map::new());
        assert_eq!(validate_extra_body(Some(&Value::Null)).unwrap(), Map::new());
        assert!(validate_extra_body(Some(&json!(["not-object"]))).is_err());
        assert!(validate_extra_body(Some(&json!({"model": "gpt-4"}))).is_err());
        assert!(validate_extra_body(Some(&json!({"stream": false}))).is_err());
        assert!(validate_extra_body(Some(&json!({"_wb_internal": true}))).is_err());

        assert_eq!(validate_extra_body_mode(None).unwrap(), EXTRA_BODY_MODE_DEFAULT);
        assert_eq!(validate_extra_body_mode(Some(&json!("default"))).unwrap(), EXTRA_BODY_MODE_DEFAULT);
        assert_eq!(validate_extra_body_mode(Some(&json!("override"))).unwrap(), EXTRA_BODY_MODE_OVERRIDE);
        assert!(validate_extra_body_mode(Some(&json!("merge"))).is_err());

        let record = json!({
            "id": "custom-1234567890ab",
            "extraBody": {
                "safety_identifier": "usr_9f81c2a0",
                "model": "should-be-dropped",
                "stream": false,
                "_wb_flag": 1
            },
            "extraBodyMode": "override"
        });
        let normalized = item_of(record.as_object().unwrap());
        assert_eq!(normalized["extraBody"], json!({"safety_identifier": "usr_9f81c2a0"}));
        assert_eq!(normalized["extraBodyMode"], json!("override"));
    }

    #[test]
    fn images_edit_style_defaults_override_and_sensenova_inference() {
        let generic = item_of(json!({ "id": "custom-1", "baseUrl": "https://relay.example.com/v1" }).as_object().unwrap());
        assert_eq!(generic["imagesEditStyle"], json!("multipart"));
        assert_eq!(effective_images_edit_style_of_provider(&generic, Some("img-1")), "multipart");

        let sensenova_legacy = item_of(json!({
            "id": "custom-2",
            "presetKey": "sensenova",
            "baseUrl": "https://token.sensenova.cn/v1",
            "models": [
                { "id": "sensenova-u1.6-lite", "enabled": true, "protocol": "images" },
                { "id": "legacy-img", "enabled": true, "protocol": "images", "imagesEditStyle": "multipart" }
            ]
        }).as_object().unwrap());
        assert_eq!(sensenova_legacy["imagesEditStyle"], json!("json"));
        assert_eq!(effective_images_edit_style_of_provider(&sensenova_legacy, Some("sensenova-u1.6-lite")), "json");
        assert_eq!(effective_images_edit_style_of_provider(&sensenova_legacy, Some("legacy-img")), "multipart");

        let sensenova_explicit_multipart = item_of(json!({
            "id": "custom-3",
            "baseUrl": "https://token.sensenova.cn/v1",
            "imagesEditStyle": "multipart",
            "models": [
                { "id": "sensenova-u1.6-lite", "enabled": true, "protocol": "images", "imagesEditStyle": "json" }
            ]
        }).as_object().unwrap());
        assert_eq!(sensenova_explicit_multipart["imagesEditStyle"], json!("multipart"));
        assert_eq!(effective_images_edit_style_of_provider(&sensenova_explicit_multipart, Some("sensenova-u1.6-lite")), "json");

        assert_eq!(validate_images_edit_style(None, Some(("sensenova", "https://token.sensenova.cn/v1"))).unwrap(), "json");
        assert_eq!(validate_images_edit_style(None, Some(("", "https://api.example.com/v1"))).unwrap(), "multipart");
        assert!(validate_images_edit_style(Some(&json!("xml")), None).is_err());
        assert!(validate_optional_images_edit_style(Some(&json!("xml"))).is_err());
        assert_eq!(validate_optional_images_edit_style(Some(&json!(""))).unwrap(), None);
        assert_eq!(validate_optional_images_edit_style(Some(&json!("JSON"))).unwrap(), Some("json".to_string()));
    }

    #[test]
    fn service_tier_validation_normalization_and_round_trip() {
        assert_eq!(validate_optional_service_tier(None).unwrap(), None);
        assert_eq!(validate_optional_service_tier(Some(&Value::Null)).unwrap(), None);
        assert_eq!(validate_optional_service_tier(Some(&json!("  "))).unwrap(), None);
        assert_eq!(validate_optional_service_tier(Some(&json!("fast"))).unwrap(), Some("priority".to_string()));
        assert_eq!(validate_optional_service_tier(Some(&json!("PRIORITY"))).unwrap(), Some("priority".to_string()));
        assert_eq!(validate_optional_service_tier(Some(&json!("ultra-fast"))).unwrap(), Some("ultrafast".to_string()));
        assert!(validate_optional_service_tier(Some(&json!("default"))).is_err());
        assert!(validate_optional_service_tier(Some(&json!("flex"))).is_err());
        assert!(validate_optional_service_tier(Some(&json!("turbo"))).is_err());
        assert!(validate_optional_service_tier(Some(&json!(123))).is_err());

        let models = validate_model_entries(&[
            json!({ "id": "gpt-6", "enabled": true, "reasoning": "high", "serviceTier": "fast" }),
            json!({ "id": "gpt-5.4", "enabled": true, "serviceTier": "" }),
        ]).unwrap();
        assert_eq!(models[0]["serviceTier"], json!("priority"));
        assert!(models[1].get("serviceTier").is_none());

        let mappings = validate_mapping_entries(&[
            json!({ "alias": "gpt-6-ultra", "target": "gpt-6", "enabled": true, "serviceTier": "ultra_fast" }),
            json!({ "alias": "gpt-6-plain", "target": "gpt-6", "enabled": true, "serviceTier": null }),
        ]).unwrap();
        assert_eq!(mappings[0]["serviceTier"], json!("ultrafast"));
        assert!(mappings[1].get("serviceTier").is_none());

        // 导入导出复用 item_of，确认合法档位完整保留、非法脏值被容错丢弃
        let record = json!({
            "id": "custom-tier01",
            "protocol": "responses",
            "models": [
                { "id": "gpt-6", "enabled": true, "serviceTier": "fast" },
                { "id": "gpt-bad", "enabled": true, "serviceTier": "bogus" }
            ],
            "mappings": [
                { "alias": "gpt-6-ultra", "target": "gpt-6", "enabled": true, "serviceTier": "ultrafast" }
            ]
        });
        let normalized = item_of(record.as_object().unwrap());
        assert_eq!(normalized["models"][0]["serviceTier"], json!("priority"));
        assert!(normalized["models"][1].get("serviceTier").is_none());
        assert_eq!(normalized["mappings"][0]["serviceTier"], json!("ultrafast"));
    }
}
