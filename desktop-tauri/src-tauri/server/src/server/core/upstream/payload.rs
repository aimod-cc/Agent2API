//! 一次转发的只读输入与**发送体选择**（从 `provider_loop.rs` 拆出，单文件行数约定）。
//!
//! ── 发送体为什么在转发前决定 ────────────────────────────────
//! 请求体从 `api::chat` **原样**进来（去重键也取自原始请求体）。内容处理只在
//! **凭证已就绪、即将发送之前**发生，按**三层**依次落到副本上：
//!
//!   ⓪ **角色归一层**（开发者角色兼容开关 `developerRoleCompat`）：把
//!      `messages` 里 `role: "developer"` 的消息归一为 `"system"`（OpenAI
//!      新版角色，自定义 OpenAI 兼容上游透传时认不全它）。开关关着或没有
//!      developer 消息 → 原体直通，零拷贝路径不受影响。
//!   ① **系统提示词层**（`core::prompt`）：按配置的模式（透传 / 替换 / 追加）
//!      把网关自有提示词写进出站 body；模式与提示词**可按提供商分别配置**
//!      （`config::KEY_PROMPT_PROVIDERS`），未单独配置的家走全局那一份。
//!      降级期（`core::degrade`）改用最小中性提示词。`passthrough` + 未降级时**一个字节都不动**（默认路径）。
//!   ② **指纹脱敏层**（`core::sanitize`）：按请求开始时的配置快照决定是否
//!      应用于当前提供商，再按词表顺序剥离 / 改写指纹。默认应用于全部提供商。
//!   ③ **会话图片压缩层**（`core::upstream::image_compress`）：开关开启时把
//!      内嵌 base64 大图缩到长边上限并重编码成 JPEG，带内容哈希缓存（多轮
//!      重发同一张原图时复用）。**只在对话链路**生效 —— 生图 / 图片编辑在
//!      本函数开头提前返回，走不到这一层。
//!
//! ①② 顺序不能反（与参考项目一致）：脱敏在后，于是网关提示词自己万一命中指纹
//! 也会被清掉。⓪ 排在它们之前：先归一角色，让后面各层与各适配器看到统一形态
//! （适配器自己的 developer→system 映射对归一后的体是幂等的）。各层都在
//! **副本**上做，客户端原始体（`ctx.body`）始终不变。
//!
//! 于是首选与故障转移到的家拿到的都是同一份处理结果；同一 provider **同池**
//! 换账号重试复用同一份（不重复处理、不重复统计 —— 键是「家 × 账号池 ×
//! 是否降级」，因为发送名跟着账号所在池走、而降级会在请求中途翻转）；
//! 「这一家没有可用凭证」时根本走不到处理点，不产生一次已转发的处理。
//!
//! ── model 字段的按家改写（备援名）────────────────────────────
//! 候选链经备援扩池后，链上某家的目录里认的可能是**备援名**而不是请求名
//! （WorkBuddy 的 `deepseek-v4.1-flash` vs 小浣熊的 `sn-deepseek-v4-1-flash`）。
//! 上游只认识自己目录里的真名，所以这一家即将发送前，body 的 model 也要换成
//! 该家承载的那个名字（`catalog::wire_target_for_provider`）—— 同家多条映射
//! （Cline 两池同名的短名）时按**当前账号所在池**选，改写只发生在
//! **发出去的字节**上：`ctx.body`（记账 / 限额键 / 日志里的模型）保持客户端
//! 请求名不变。与脱敏同一个时机与缓存口径：同一家同池换账号重试复用同一份。
//!
//! ── 但「限额键」是个例外：它必须是改写后的真名 ──────────────────
//! 上面那句「限额键保持请求名不变」在 2026-09 之前是这么写的，也正是那次
//! 事故的根因：限额是**上游按真名记的**，冷却键用请求名会写在一个上游永远
//! 不认的名字上（映射别名），于是判定侧查不到、已限额的账号被反复选中。
//! 现在 [`send_body`] 把改写结果一并交出来（[`SendBody::wire_model`]），
//! 调用方拿它当冷却键 —— 记账 / 日志里的模型仍是请求名，只有 `rateLimits`
//! 的键跟着上游走。完整论证见 `routing::CooldownKeys`。
//!
//! ── 思考等级绑定（`mappings[].reasoning`）为什么也在这一步 ─────
//! 等级与「这一家收哪个模型名」是**同一条映射**上的两个属性，因此两者在同一次
//! 解析里一起取出（`catalog::wire_target_for_provider` 返回的 `WireTarget`
//! 同时带着 `model` 与 `reasoning`）—— 这是「A 家的等级不会用到 B 家」的保证：
//! 只要两处各解析一次映射，两处各自的候选选择规则迟早分叉。等级随后交给**承载
//! 那家**的 `ProviderAdapter::reasoning_patch` 翻译（每家自己能收什么由它回答），
//! 注入点不判断各家的档位取值。绑定优先于客户端参数，只有适配器确认支持后才
//! 清理冲突字段并提交覆盖；关闭思考或不支持的档位仍保持原请求。
//!
//! 处理算法本身不在这里：指纹改写在 `core::sanitize`，模型名判定在
//! `core::providers::catalog`（本模块只决定「在什么时机、对哪一家、用哪一份」）。

use std::borrow::Cow;
use std::sync::Arc;

use axum::http::HeaderMap;
use serde_json::Value;

use crate::server::logging;

use super::usage::RequestTelemetry;

/// 一次转发的只读输入（打包传入，避免多参数函数在两层循环里各自展开）。
#[derive(Clone)]
pub(super) struct ProviderContext<'a> {
    /// 客户端请求体（**原始**：已 stream:true；未做任何内容处理；未注入 system
    /// —— 那是适配器的事）。各 provider 的实际发送体由 [`send_body`] 决定。
    pub body: &'a Value,
    pub native: Option<&'a crate::server::core::protocol::native::NativeRequest>,
    pub routing: super::route_context::RequestRouting,
    pub error_policy: Arc<crate::server::config::error_policy::ErrorPolicySnapshot>,
    pub parallel_policy: Arc<crate::server::config::parallel_policy::ParallelPolicySnapshot>,
    pub vision: Option<Arc<super::vision_compat::RequestVision>>,
    pub direct_provider: Option<String>,
    pub direct_model: Option<String>,
    /// 网关确认并改写的压缩请求；入站伪造标记已在模型解析时剥离。
    pub compact_routed: bool,
    pub title_routed: bool,
    /// 客户端是否要流式（决定成功后的形态：SSE 透传 or 聚合）
    pub stream: bool,
    pub images: Option<crate::server::core::providers::images::ImageOperation>,
    pub embeddings: bool,
    /// 语音合成（POST /v1/audio/speech）：与 embeddings 同为「非对话」形态，
    /// 决定发送体不注入对话语义、候选过滤走非对话分支。
    pub tts: bool,
    /// 语音转写（POST /v1/audio/transcriptions）：非对话形态，透传 multipart 音频。
    pub transcription: bool,
    pub rerank: bool,
    pub decision: Option<crate::server::core::protocol::decisions::DecisionProtocol>,
    /// 客户端入站请求头（适配器契约的一部分；本期实现不读）
    pub client_headers: &'a HeaderMap,
    /// usage / 尝试次数旁路槽
    pub telemetry: &'a Arc<RequestTelemetry>,
    /// 开关、词表与提供商范围必须共用一次请求快照，避免重试中途改变请求内容。
    pub sanitize: &'a crate::server::config::SanitizeSettings,
    /// 本次请求的隐私脱敏配置快照（按请求锁定，与 `sanitize` 同口径）。
    pub privacy: Arc<crate::server::core::privacy::CompiledPrivacySettings>,
    /// 本次请求的隐私脱敏内存映射库（稳定模式借用全局实例，单次随机模式持有请求级独立实例）。
    pub privacy_vault: crate::server::core::privacy::RequestVault,
    /// 本次请求的**开发者角色兼容**开关快照（请求开始时取一次，与
    /// `sanitize` 同一取舍：同一次请求内各家的判定必须一致）。
    ///
    /// 开启时 [`send_body`] 在最前面把 `messages` 里 `role: "developer"` 的消息
    /// 归一为 `"system"`（OpenAI 新版 API 的角色；自定义 OpenAI 兼容上游是请求体
    /// 原样透传的，不归一就会把 developer 原样发出去）。默认开，见
    /// `config::KEY_DEVELOPER_ROLE_COMPAT`。
    pub developer_role_compat: bool,
    /// 本次请求的**会话图片压缩**设置快照（请求开始时按请求取一次）。
    ///
    /// `Copy` 值直接内嵌（不像 `sanitize` / `prompt` 那样传引用）：字段少、
    /// 无堆分配，取值比借用来得省事。开启时 [`send_body`] 在对话链路上把
    /// 内嵌 base64 大图压小（见 `upstream::image_compress` 模块头）；生图 /
    /// 图片编辑在本函数开头已提前返回，天然不经过它。
    pub image_compress: crate::server::config::ImageCompressSettings,
    /// 本次请求的**系统提示词决定**（模式 + 文本，请求开始时从配置快照取一次）。
    ///
    /// 与 `sanitize` 同一取舍：模式与文本在同一次请求内必须一致，
    /// 否则会出现「前一家换了提示词、后一家没换」。文本以借用形式随请求传递
    /// （提示词可能几百行，逐请求克隆纯属浪费），生命周期由
    /// `upstream::forward` 的配置快照持有。
    ///
    /// 它**不是**只读的：撞内容拦截后本请求会切到中性提示词（降级），
    /// 那个开关不在本结构里 —— 它由转发层按请求持有并传给 [`send_body`]。
    pub prompt: crate::server::core::prompt::PromptPlan<'a>,
    /// 助手自己的 system 不受网关提示词替换、追加或降级影响。
    pub preserve_system_prompt: bool,
    /// 本次请求命中的网关 Key 的**可用提供商**白名单（R9；`None` = 不限制，
    /// 见 `core::key_scope` 模块头）。
    ///
    /// 为什么放在这里（转发上下文）而不是让选路层自己去读请求扩展：本结构就是
    /// 「一次转发的只读输入」的汇聚点（脱敏开关、客户端头、telemetry 都在这里），
    /// 候选链的过滤与它同源 —— 两个消费方（候选链过滤、选路循环）读同一份快照，
    /// 语义不会中途漂移。传引用是因为它由 `upstream::forward` 的栈帧持有，
    /// 生命周期覆盖整条转发链。
    pub key_scope: Option<&'a crate::server::core::key_scope::KeyScope>,
    /// 只准用这个账号（模型测试；`None` = 走全局优先级队列）。
    ///
    /// 与 `key_scope` 同一分工：它是「本次转发的收窄条件」，被选路与换号两处
    /// 读同一份，语义不会中途漂移。收窄的语义见
    /// [`super::ForwardRequest::pinned_account`] 与 `rotate::accounts_in_providers`。
    pub pinned_account: Option<&'a str>,
    /// 跳过按模型路由的启停门禁（模型测试的「未启用也能测」；语义与取舍见
    /// [`super::ForwardRequest::ignore_model_gate`]）。候选链改从 `key_scope`
    /// 白名单取 —— 它是唯一的候选来源，两处读的是同一份事实。
    pub ignore_model_gate: bool,
    /// 单次请求的出网代理临时覆盖（模型测试专用；`None` = 跟随账号配置）。
    pub proxy_override: Option<&'a super::ProxyOverride>,
}

/// 某一家 provider 实际要发送的请求体（**每次转发前**决定，不做跨家复用），
/// 以及这次发送用的上游模型名。
///
/// ── 为什么把「上游模型名」和请求体绑在一个返回值里（别拆成两次解析）──
/// 这个名字是**限额冷却的键**：上游按它记额度，`rateLimits` 也按它落盘
/// （见 `routing::CooldownKeys`）。它必须与**真正发出去的字节**同源 ——
/// 若调用方自己再调一次 `wire_target_for_provider` 去算，就有了两处解析、
/// 两个可能分叉的答案，而分叉的表现正是本项目最忌讳的那类静默错误：
/// 「冷却写在一个键上、查在另一个键上，于是已限额的账号被反复选中」。
/// 一次解析、两个产物（字节 + 名字）同源，这种错在结构上就不可能发生。
///
/// `wire_model` 在请求体没有 `model` 字段时是空串（那时上游收到的是它自己的
/// 默认模型，网关无从知道名字，冷却也按空键走 —— 与改造前逐字一致）。
pub(super) struct SendBody<'a> {
    /// 实际要发出去的请求体：脱敏未命中且模型名无需改写时借用客户端原始
    /// body（零拷贝），否则是处理副本。
    pub body: Cow<'a, Value>,
    /// 该家实际收到的上游模型名 —— 也是它 `rateLimits` 冷却的键。
    pub wire_model: String,
    pub wire_reasoning: Option<String>,
}

/// 某一家 provider 实际要发送的请求体（**每次转发前**决定，不做跨家复用）。
///
/// 返回 [`SendBody`]：指纹脱敏未命中且模型名无需改写时零拷贝借出客户端原始
/// body；脱敏命中或需要把 model 换成该家真名时借出处理副本。判定与处理分别在
/// `core::sanitize` / `core::providers::catalog`，本函数只负责「在正确的
/// 时机问一次」—— 时机是「这一家即将发送之前」，所以同一家内部换账号重试
/// 不会重复处理、重复统计。
///
/// **顺带采集上游模型名**：发给该家的名字在这里定稿（无论是否改写），
/// 立即记入 telemetry（覆盖式，最后一次为准 —— 与 provider 字段同一口径，
/// 429 换家后留下的是实际承载那一次的名字）。请求日志的「上游模型」列
/// 因此不再需要猜测。
///
/// **顺带采集脱敏命中**：`sanitize_body` 返回的命中标签立即写进 telemetry，
/// 于是「这次请求命中了哪几条规则」跟着请求一起落进请求日志的 `sensitiveHits`。
/// 采集点只能是这里 —— 只有本函数拿得到那份命中明细。
///
/// ── 采集是**累计**而不是覆盖 ─────────────────────────────────
/// 与 `note_attempt` 的「最后一次为准」不同，命中按**并集**累加：候选链上
/// A 家处理过、降级到 B 家又处理一次，同一条规则会被两轮各命中一次。
/// 「这次请求命中了什么」才是用户要的答案（B 家只是同一份内容又匹配了一遍），
/// 所以同一家重复发送时不重复计（`send_cache` 已经保证了这一点：同一家同池
/// 的发送体只算一次），跨家则合并计数。
/// 实时性上也有必要：命中发生在**某一家即将发送时**，那时请求还没收尾，
/// telemetry 槽位还开着（记账点读快照在最后）。
///
/// ── 为什么是 async（插件架构改动）─────────────────────────────
/// 内部的思考档位注入要问适配器「这个等级翻译成什么字段」，而插件实现
/// 在另一个进程里（`reasoning_patch_async`）。三处调用点（
/// `provider_loop` 的两条发送路径）本来就在 async 函数里，改成 async 不
/// 产生额外的状态机成本。
pub(super) async fn send_body<'a>(
    ctx: &'a ProviderContext<'_>,
    provider_id: &str,
    account: Option<&Value>,
    degraded: bool,
) -> Result<SendBody<'a>, crate::server::errors::GatewayError> {
    if ctx.images.is_some()
        || ctx.embeddings
        || ctx.tts
        || ctx.transcription
        || ctx.rerank
        || ctx.decision.is_some()
    {
        let requested = ctx.body.get("model").and_then(Value::as_str).unwrap_or("");
        let wire = crate::server::core::providers::catalog::wire_target_for_provider(
            requested, provider_id, account,
        );
        let mut body = Cow::Borrowed(ctx.body);
        rewrite_model(&mut body, requested, &wire.model, provider_id);
        ctx.telemetry.note_upstream_model(&wire.model);
        ctx.telemetry.note_upstream_reasoning(None);
        return Ok(SendBody { body, wire_model: wire.model, wire_reasoning: None });
    }
    // 提前解析该家要收的上游目标（同源，供系统提示词层的「上游模型」条件与后文模型改写共用）。
    let requested = ctx
        .body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let candidate = account.and_then(crate::server::core::routing_groups::candidate_model);
    let direct = ctx.direct_model.as_deref().or(candidate);
    let wire = (!requested.is_empty()).then(|| {
        if let Some(model) = ctx.direct_model.as_deref() {
            crate::server::core::providers::catalog::WireTarget {
                model: model.to_string(),
                reasoning: None,
            }
        } else if let Some(model) = candidate {
            crate::server::core::providers::catalog::direct_wire_target_for_provider(
                model,
                provider_id,
            )
        } else {
            crate::server::core::providers::catalog::wire_target_for_provider(
                &requested,
                provider_id,
                account,
            )
        }
    });
    let prompt_upstream_model = if let Some(model) = direct {
        model.to_string()
    } else if requested.is_empty() {
        String::new()
    } else if crate::server::core::custom_providers::is_custom_provider_id(provider_id) {
        crate::server::core::providers::custom::forward::cooldown_model(provider_id, &requested)
    } else {
        wire.as_ref().map(|target| target.model.clone()).unwrap_or_default()
    };
    // ── ⓪ 角色归一层（开发者角色兼容开关）+ 停止词形态归一 ────────────
    // 在所有改写**之前**：先把 developer 角色归一成 system，并把顶层单字符串
    // `stop` 归一为单元素数组（空串/空数组移除），让后面各层与各适配器看到统一形态。
    // 两者均无需改动时保持零拷贝；角色层已克隆时直接在副本上原地归一 `stop`，避免二次克隆。
    let role_base: Cow<'a, Value> =
        match normalize_developer_role(ctx.body, ctx.developer_role_compat) {
            Some((mut next, changed)) => {
                logging::verbose(
                    "[Upstream]",
                    &format!(
                        "角色归一层：developer → system × {changed} 条 provider={provider_id}（开发者角色兼容）"
                    ),
                );
                if super::stop_normalize::normalize_stop_in_place(&mut next) {
                    logging::verbose(
                        "[Upstream]",
                        &format!("停止词形态归一：已将顶层 stop 整理为上游兼容形态 provider={provider_id}"),
                    );
                }
                Cow::Owned(next)
            }
            None => match super::stop_normalize::normalize_stop(ctx.body) {
                Some(next) => {
                    logging::verbose(
                        "[Upstream]",
                        &format!("停止词形态归一：已将顶层 stop 整理为上游兼容形态 provider={provider_id}"),
                    );
                    Cow::Owned(next)
                }
                None => Cow::Borrowed(ctx.body),
            },
        };
    // ── ① 系统提示词层（网关自有提示词：透传 / 替换 / 追加）──────────────
    // 在脱敏**之前**：与参考项目同序（提示词改写 → 脱敏），于是网关提示词
    // 自己万一命中指纹也会被后一层清掉；反过来的话，「刚换上去的那段提示词」
    // 就没人过一遍了。
    //
    // 取**哪一份**是按家的（逐家覆盖见 `config::KEY_PROMPT_PROVIDERS`）：本函数
    // 正是「某一家即将发送之前」那一刻，`provider_id` 与映射后的上游模型名都已在手上。
    //
    // `degraded` = 本请求是否已进入降级（请求开始时状态机已生效，或本次撞了
    // 内容拦截后由转发层置位）：降级期用最小中性提示词（`custom` 模式除外，
    // 见 `PromptChoice::text_for`）。
    let prompt = ctx.prompt.for_provider(provider_id, &prompt_upstream_model);
    let processed = if ctx.preserve_system_prompt { None } else { prompt.apply(role_base.as_ref(), degraded) };
    let after_prompt = match processed {
        Some(next) => {
            logging::verbose(
                "[Upstream]",
                &format!(
                    "系统提示词层：{}（{}）provider={} upstream={} messages {} → {}",
                    prompt.mode.label(),
                    if degraded && prompt.mode.degradable() {
                        "降级期：中性提示词"
                    } else {
                        prompt.source.label()
                    },
                    provider_id,
                    if prompt_upstream_model.is_empty() { "-" } else { &prompt_upstream_model },
                    message_count(ctx.body),
                    message_count(&next),
                ),
            );
            Cow::Owned(next)
        }
        None => role_base,
    };
    // ── ② 关键词替换层（全局词表 + 插件专属规则，核心规则见 `core::sanitize`）──
    let body = if ctx.sanitize.applies_to(provider_id) {
        match crate::server::core::sanitize::sanitize_body(after_prompt.as_ref(), &ctx.sanitize.rules) {
            Some((scrubbed, hits)) => {
                if !hits.is_empty() {
                    ctx.telemetry.note_sensitive_hits(&hits);
                }
                Cow::Owned(scrubbed)
            }
            None => after_prompt,
        }
    } else {
        after_prompt
    };
    let body = if let Some(plugin_rules) = ctx.sanitize.plugin_rules_for(provider_id) {
        match crate::server::core::sanitize::sanitize_body(body.as_ref(), &plugin_rules) {
            Some((scrubbed, hits)) => {
                if !hits.is_empty() {
                    ctx.telemetry.note_sensitive_hits(&hits);
                }
                Cow::Owned(scrubbed)
            }
            None => body,
        }
    } else {
        body
    };
    // ── ②.5 隐私脱敏层（核心规则见 `core::privacy`）─────────────────────
    let body = if ctx.privacy.applies_to(provider_id) {
        match crate::server::core::privacy::mask_chat_body(
            body.as_ref(),
            &ctx.privacy,
            &ctx.privacy_vault,
        ) {
            crate::server::core::privacy::PrivacyBodyOutcome::Unchanged => body,
            crate::server::core::privacy::PrivacyBodyOutcome::Warned { hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
                body
            }
            crate::server::core::privacy::PrivacyBodyOutcome::Masked { body: masked, hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
                if ctx.privacy.settings.reversible {
                    ctx.telemetry.mark_privacy_reversible();
                }
                Cow::Owned(masked)
            }
            crate::server::core::privacy::PrivacyBodyOutcome::Blocked { message, hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
                return Err(crate::server::errors::GatewayError::bad_request(message)
                    .with_code("privacy_blocked"));
            }
        }
    } else {
        body
    };
    // ── ③ 会话图片压缩层（仅对话链路）─────────────────────────────────
    // 把内嵌 base64 大图缩到长边上限并重编码（参数与开关见
    // `config::ImageCompressSettings`），顺带以内容哈希缓存压缩结果 ——
    // 多轮对话里客户端每轮重发同一张原图时直接命中，不再重复解码编码。
    //
    // 生图 / 图片编辑在函数开头（`ctx.images.is_some()`）就提前返回了，走不到
    // 这里 —— 需求明确本功能只作用在对话场景。
    //
    // 纯 CPU 活（一张几 MB 的图可能几百毫秒），经 `blocking::in_place` 让出
    // 当前 tokio worker（多线程运行时下 `block_in_place`；否则就地跑）。只在
    // 真有候选图时才克隆请求体（`has_compressible` 早退，多数请求零拷贝）。
    let body = if ctx.image_compress.enabled
        && crate::server::core::upstream::image_compress::has_compressible(body.as_ref())
    {
        let settings = ctx.image_compress;
        let mut owned = body.into_owned();
        let stats = crate::server::core::blocking::in_place(|| {
            crate::server::core::upstream::image_compress::compress_images_in_place(
                &mut owned, &settings,
            )
        });
        if stats.changed() {
            logging::verbose(
                "[Upstream]",
                &format!(
                    "会话图片压缩：{} 张 provider={provider_id} {}KB -> {}KB",
                    stats.compressed,
                    stats.bytes_before / 1024,
                    stats.bytes_after / 1024,
                ),
            );
        }
        Cow::Owned(owned)
    } else {
        body
    };
    // ── ④ 原生（服务端执行）工具声明闸门 ──────────────────────────────
    // 内置家是各家官方客户端的后端：官方客户端只声明 `type:"function"` 的函数
    // 工具（联网搜索走客户端自己的链路），上游对原生工具类型的处理从「整轮 400」
    // （CatPaw）到「静默剔除」（Qoder / Trae）都有 —— 所以统一在这里降级：
    // 剔除 + 留痕，各家适配器看到的永远只有函数工具。
    //
    // 自定义家**不**走这道闸门（判据是 `is_custom_provider_id`）：chat 分支只剔
    // 带标记的跨协议声明（透传是它的契约，见 `providers::custom::forward`），
    // 翻译分支在出站转换器里自己处理。这里先剔会把客户端声明的 chat 方言原生
    // 工具（智谱那套）也一并删掉，与透传契约矛盾。
    // 日后若某家确认支持某个原生工具，在这里（唯一闸门）按家/按类型开白即可。
    // 完整取舍见 `core::protocol::native_tool` 的模块头。
    let mut body = if crate::server::core::custom_providers::is_custom_provider_id(provider_id)
        || crate::server::core::providers::subscriptions::native_protocol(provider_id).is_some() {
        body
    } else {
        let after_native = match crate::server::core::protocol::native_tool::downgrade(body.as_ref()) {
            Some((next, dropped)) => {
                logging::log(
                    "[Upstream]",
                    &dropped.describe(
                        Some(provider_id),
                        Some("本上游只承载 type:\"function\" 的函数工具"),
                    ),
                );
                Cow::Owned(next)
            }
            None => body,
        };
        // ── ④.5 工具 JSON Schema 本地 $ref / $defs 解引用 ───────────────
        // 部分内置上游（如 WorkBuddy 国内版）不会解析 tools[].function.parameters 中的
        // 本地 $ref/$defs，遇到即整单拒收（400/11133）。无引用时零拷贝直通。
        match crate::server::core::protocol::tool_schema::deref_tools_in_body(after_native.as_ref()) {
            Some((next, changed)) => {
                logging::verbose(
                    "[Upstream]",
                    &format!(
                        "工具 schema 解引用：展开本地 $ref/$defs × {changed} 个工具 provider={provider_id}"
                    ),
                );
                Cow::Owned(next)
            }
            None => after_native,
        }
    };
    let Some(wire) = wire else {
        // 没有 model 字段：不改写，也没有可用的冷却键（空串，与改造前一致）
        ctx.telemetry.note_upstream_reasoning(None);
        return Ok(SendBody { body, wire_model: requested, wire_reasoning: None });
    };
    // 复用前文一次解析出的该家真名与思考等级（同源，见模块头）
    ctx.telemetry.note_upstream_model(&wire.model);
    rewrite_model(&mut body, &requested, &wire.model, provider_id);
    if ctx.compact_routed {
        crate::server::core::compact_routing::parameters::cap_output(&mut body, provider_id, &wire.model);
    }
    // 路由组成员级推理强度覆盖（commit: 成员级 effort 透传）：
    // 命中路由组候选账号时，`routingEffort` 字段随账号注入；若成员配置了 effort，
    // 用它覆盖 wire.reasoning（catalog 级），否则沿用 catalog 级 reasoning。
    let member_effort = account
        .and_then(crate::server::core::routing_groups::candidate_effort)
        .map(str::to_string);
    let effective_reasoning = match (member_effort.as_deref(), wire.reasoning.as_deref()) {
        (Some(member), _) => Some(member.to_string()),
        (None, catalog) => catalog.map(str::to_string),
        (None, None) => None,
    };
    let reasoning = apply_reasoning_outcome(
        &mut body,
        provider_id,
        &requested,
        &wire.model,
        effective_reasoning.as_deref(),
    )
    .await;
    // ── ④.6 思考开关与档位冲突归一（issue #928）─────────────────────────
    // 仅在映射未注入覆盖时（包括未绑定或适配器跳过），清理客户端同时传入的冲突参数
    // （如 thinking=disabled / enable_thinking=false + reasoning_effort=high），避免小浣熊
    // 等插件直接返回 400 并触发无意义的换号降级。使用显式 `injected` 标记，防止对象形态
    // 的注入值被误判为未覆盖。无冲突时零拷贝。
    normalize_uninjected_reasoning(&mut body, provider_id, &wire.model, &reasoning);
    // 未注入时读取原有客户端参数；绑定成功时以覆盖后的等级为准。
    let upstream_reasoning = reasoning
        .telemetry_level
        .or_else(|| outbound_reasoning_of(provider_id, &body));
    ctx.telemetry.note_upstream_reasoning(upstream_reasoning.clone());
    Ok(SendBody { body, wire_model: wire.model, wire_reasoning: upstream_reasoning })
}

/// 承载家的 [`ProviderAdapter::outbound_reasoning`]（读发送体里随行的等级）。
///
/// 未知 provider id 返回 None：与 [`apply_reasoning`] 里同一条防御 ——
/// 选路早已校验过注册表，走到这里还查不到说明调用链坏了，什么都不做比 panic 安全。
///
/// ── 插件家为什么返回 None ────────────────────────────────────
/// 这个方法在同步上下文里（发送体构建的收尾），插件实现要走 RPC，没法在这里
/// await。它的唯一用途是**遥测**「这次实际发出去的思考等级」，缺了不影响
/// 字节 —— 插件家记 `None`（显示层按「没记录」处理），等 P6 把
/// `ChatPlan` 扩成带 reasoning 字段时再补。
pub(super) fn outbound_reasoning_of(provider_id: &str, body: &Value) -> Option<String> {
    // 内置家走静态注册表（零分配）；插件家在同步上下文里无法 await，
    // 走 `adapter_by_id` 也只是拿到本地缓存（`outbound_reasoning` 是纯读）。
    match crate::server::core::providers::kind_from_id(provider_id) {
        Some(kind) => crate::server::core::providers::adapter::adapter_for(kind).outbound_reasoning(body),
        None => crate::server::core::providers::adapter::adapter_by_id(provider_id)?
            .outbound_reasoning(body),
    }
}

/// 请求体里的消息条数（提示词层的详细日志用；没有 messages 数组时给 0）。
fn message_count(body: &Value) -> usize {
    body.get("messages")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

/// 角色归一层：把 `messages` 里 `role: "developer"` 的消息改写为 `"system"`
/// （开发者角色兼容，见 `config::KEY_DEVELOPER_ROLE_COMPAT`）。
///
/// 返回 `None` = 一个字节都没动（开关关着、没有 messages 数组、或里面没有
/// developer 消息）—— 调用方继续沿用原始体，零拷贝路径不被打扰；`Some`
/// 里是改写后的**完整副本**与改写条数。角色比较按小写折叠（与各协议适配器
/// `responses_outbound` / `anthropic_outbound` 的既有映射同一口径），原值是
/// `Developer` 这类大小写变体也一并归一。
///
/// 只有预检到 developer 消息才 clone 整个请求体：messages 通常是一份请求里
/// 最大的一块，深拷贝只该发生在确实要写字的时候 —— 这也是本函数为什么不
/// 接收 `&mut Cow`（像 `rewrite_model` 那样）而是返回 Option：开关关着时连
/// `to_mut()` 的边界都不用碰。
fn normalize_developer_role(body: &Value, enabled: bool) -> Option<(Value, usize)> {
    if !enabled {
        return None;
    }
    let messages = body.get("messages")?.as_array()?;
    let hits = messages
        .iter()
        .filter(|message| {
            message
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|role| role.eq_ignore_ascii_case("developer"))
        })
        .count();
    if hits == 0 {
        return None;
    }
    let mut next = body.clone();
    let mut changed = 0usize;
    if let Some(list) = next.get_mut("messages").and_then(Value::as_array_mut) {
        for message in list.iter_mut() {
            if message
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|role| role.eq_ignore_ascii_case("developer"))
            {
                if let Some(slot) = message.get_mut("role") {
                    *slot = Value::String("system".to_string());
                    changed += 1;
                }
            }
        }
    }
    (changed > 0).then_some((next, changed))
}

/// 把发送体里的 model 字段换成该 provider 认识的真名（仅当需要换时才复制）。
///
/// `requested` 是请求名、`wire` 是 `catalog::wire_target_for_provider` 已经算好
/// 的该家真名（调用方算一次，这里不再查目录）；只有两者**逐字节相同**时才保持
/// 借用零拷贝 —— 大小写不同**也必须改写**：目录里返回的精确大小写是上游认的
/// id（Loomy 目录就是 `GLM-5.3-Flash`，客户端常发小写），只差大小写时不改，
/// 上游会当成未知模型静默回落（实测：`glm-5.3-flash` 被回落成
/// `deepseek-v4-flash-0731`，图片能力随之丢失）。
fn rewrite_model(body: &mut Cow<'_, Value>, requested: &str, wire: &str, provider_id: &str) {
    if wire == requested {
        return;
    }
    logging::verbose(
        "[Upstream]",
        &format!("provider={provider_id} 按该家目录改写模型名 {requested} → {wire}（备援名）"),
    );
    let object = body.to_mut().as_object_mut();
    if let Some(object) = object {
        object.insert("model".to_string(), Value::String(wire.to_string()));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ReasoningOutcome {
    injected: bool,
    telemetry_level: Option<String>,
}

fn normalize_uninjected_reasoning(
    body: &mut Cow<'_, Value>,
    provider_id: &str,
    wire_model: &str,
    outcome: &ReasoningOutcome,
) {
    if outcome.injected {
        return;
    }
    if let Some((normalized, reason)) =
        crate::server::core::model_rules::normalize_conflicting_thinking_effort(body.as_ref())
    {
        logging::verbose(
            "[Upstream]",
            &format!("provider={provider_id} model={wire_model} {reason}"),
        );
        *body = Cow::Owned(normalized);
    }
}

/// 把映射上绑的思考等级交给**承载这家**的适配器翻译，并按结果改写发送体。
///
/// ── 为什么整段注入都在这里（而不是各家适配器内部）─────────────
/// 适配器只回答「这一家怎么翻译」（`ProviderAdapter::reasoning_patch` 返回
/// 字段名与取值或一句「不注入」），改写动作、日志、以及「哪些等级根本不该问」
/// 这三件事是通用的，放在这一处：五家各写一遍同样的注入代码，漏掉任何一处
/// 都会变成「某家的绑定静默失效」。
///
/// ── 两道在**问适配器之前**就拦下的闸（顺序有意义）─────────────
///   1. `level = None`：这条映射没绑等级（或这次发送是原生直发且本家没有
///      对应条目）—— 绝大多数请求走这一条，直接返回；
///   2. `off` / `none`：**关闭思考**。本项目没有安全的表达方式（Qoder 的
///      `enable_thinking = false` 会让 Qwen3.8 系列异常，CatPaw 没有这一档），
///      所以根本不问适配器 —— 让每家自己判断会诱使某家实现成「发一个 false」，
///      而那正是本项目明令避免的。判据与理由在 `model_rules::reasoning`。
///
/// 其余情形（表外自定义等级、这家不接）由适配器返回 `Skip`
/// 并给出原因 —— 那些都是**各家自己的知识**，这里不替它判断。
///
/// ── 日志与「不改写」的关系 ──────────────────────────────────
/// 成功与跳过都记一行 verbose。适配器只读取清理后的副本；返回 `Set` 时提交
/// 副本，返回 `Skip` 时原发送体不变。没有绑定时仍沿用零拷贝路径。
///
/// ── 「注入」这个词的边界（读日志时别误解）─────────────────────
/// 这一行说的是「**把值写进了发出去的请求体**」，不是「上游一定会照它执行」：
/// 适配器给出 `Set` 时就已经确认了本家认这个字段（那是它的判断，见
/// `reasoning_patch` 的契约），但**值**仍可能被本家的协议层再加工 ——
/// Qoder 的 `protocol::resolve_thinking` 就会按模型自己声明的 efforts 归一与
/// 回退（例如 `minimal` → `low`、模型不支持的档位退回该模型默认档）。
/// 那一步的上下文（模型声明）只有协议层拿得到，所以它留在那边是对的；
/// 这里不做二次记录，免得两处日志各说一个值。
///
/// 文案里带上 `requested → wire_model`（与 `rewrite_model` 那条同一形状）：
/// 同名映射（对外名与上游 id 相同）时两者相同，用户仍能从这一行看出
/// 「这条等级来自哪条映射」；不同名时它就是「这条映射做了什么改写」的完整记录。
///
/// **覆盖会清理客户端的冲突思考参数**，避免别名字段或预算让旧等级重新生效；
/// 不清理消息中的思考内容，也不修改客户端原始请求。
///
/// 返回值是**注入成功时的档位字符串**（`Set` 分支里写进 body 的那个值；
/// `value` 不是字符串形态时给 None）：调用方拿它当「上游等级」采集的第一优先
/// 来源 —— 映射绑定生效时它就是发出去的档位（CatPaw 的归并已在 patch 内完成）。
/// 其余分支（没绑 / 关闭思考 / Skip / 请求体不是对象）一律返回 None，
/// 由调用方改问承载家的 `outbound_reasoning`。
pub(super) async fn apply_reasoning(
    body: &mut Cow<'_, Value>,
    provider_id: &str,
    requested: &str,
    wire_model: &str,
    level: Option<&str>,
) -> Option<String> {
    apply_reasoning_outcome(body, provider_id, requested, wire_model, level)
        .await
        .telemetry_level
}

async fn apply_reasoning_outcome(
    body: &mut Cow<'_, Value>,
    provider_id: &str,
    requested: &str,
    wire_model: &str,
    level: Option<&str>,
) -> ReasoningOutcome {
    let Some(level) = level.map(str::trim).filter(|text| !text.is_empty()) else {
        return ReasoningOutcome::default();
    };
    if crate::server::core::model_rules::reasoning_is_off(level) {
        logging::verbose(
            "[Upstream]",
            &format!(
                "provider={provider_id} 映射 {requested} → {wire_model} 绑定的思考等级为\
                 「{level}」（关闭思考），本网关不向任何上游发「关闭思考」字段，跳过注入"
            ),
        );
        return ReasoningOutcome::default();
    }
    // 未知 provider id 直接返回：选路早已按注册表校验过（`provider_loop` 对未知
    // id 直接 503），走到这里说明调用链坏了 —— 什么都不做比 panic 安全
    // （release 是 panic=abort）。
    //
    // 插件家在这里**保留**：`reasoning_patch_async` 正是为它们加的异步
    // 伴生方法（内置家转调同步实现，零成本），所以统一走 `adapter_by_id`
    // —— 它先查内置枚举、再查插件表，两者都能拿到。
    let Some(adapter) = crate::server::core::providers::adapter::adapter_by_id(provider_id) else {
        return ReasoningOutcome::default();
    };
    // 旧插件会在客户端已指定时跳过绑定；翻译只看清理后的副本，失败不改发送体。
    let mut patched_body = body.as_ref().clone();
    crate::server::core::model_rules::clear_reasoning_controls(&mut patched_body);
    match adapter.reasoning_patch_async(level, wire_model, &patched_body).await {
        crate::server::core::providers::adapter::ReasoningPatch::Set { field, value } => {
            let Some(object) = patched_body.as_object_mut() else {
                logging::verbose(
                    "[Upstream]",
                    &format!(
                        "provider={provider_id} 映射 {requested} → {wire_model} \
                         绑定的思考等级 {level} 未注入：请求体不是 JSON 对象"
                    ),
                );
                return ReasoningOutcome::default();
            };
            logging::verbose(
                "[Upstream]",
                &format!(
                    "provider={provider_id} 映射 {requested} → {wire_model} \
                     注入思考等级 {level} → {field}={value}"
                ),
            );
            // 采集用值在 move 前取出：字符串形态才是「档位」，其它形态（将来
            // 某家的开关 / 对象）交给调用方那侧的 outbound_reasoning 再读
            let telemetry_level = value.as_str().map(str::to_string);
            object.insert(field.to_string(), value);
            *body = Cow::Owned(patched_body);
            ReasoningOutcome {
                injected: true,
                telemetry_level,
            }
        }
        crate::server::core::providers::adapter::ReasoningPatch::Skip { reason } => {
            logging::verbose(
                "[Upstream]",
                &format!(
                    "provider={provider_id} 映射 {requested} → {wire_model} \
                     绑定的思考等级 {level} 未注入：{reason}"
                ),
            );
            ReasoningOutcome::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn object_injected_reasoning_is_marked_injected_and_not_renormalized() {
        let original = json!({
            "enable_thinking": false,
            "reasoning": { "effort": "high" }
        });
        let mut body = Cow::Owned(original.clone());
        let outcome = ReasoningOutcome {
            injected: true,
            telemetry_level: None,
        };
        normalize_uninjected_reasoning(&mut body, "plugin-demo", "demo-model", &outcome);
        assert_eq!(body.as_ref(), &original);
    }

    #[test]
    fn uninjected_reasoning_normalizes_conflicting_switch_and_effort() {
        let mut body = Cow::Owned(json!({
            "enable_thinking": false,
            "reasoning": { "effort": "high" }
        }));
        let outcome = ReasoningOutcome::default();
        normalize_uninjected_reasoning(&mut body, "raccoon", "sn-deepseek-v4-1-flash-1017", &outcome);
        assert_eq!(body.as_ref(), &json!({ "enable_thinking": false }));
    }
}