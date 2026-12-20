use serde_json::Value;

use crate::server::core::account_store::policy_cooldowns::ClearedCooldown;
use crate::server::core::providers::adapter::ProviderAdapter;
#[cfg(test)]
use crate::server::core::providers::adapter::UpstreamErrorClass;
#[cfg(test)]
use crate::server::errors::GatewayError;
#[cfg(test)]
use crate::server::logging;

use super::super as upstream;
#[cfg(test)]
use super::budget::{OutboundFailure, RetryBudget};
#[cfg(test)]
use upstream::request::TransportRequest;
#[cfg(test)]
use upstream::cancellation;
use upstream::connections::ConnectionGuard;
use upstream::{account_label, rotate, ForwardOutcome, InFlightGuard, RouteTarget, UpstreamService};

/// 维护释放时机。
/// 有状态路径的槽位处理：**流式挂到流上、非流式当即释放**（见 `attempt_stateful`）。
///
/// 为什么要挂到流上（而不是拿个 outcome 就放行）：去重队列的语义是「相同 body 的
/// 快速重试在代理内排队等前一个**完成**」，而「完成」的定义是「响应字节下发完」
/// （`InFlightGuard` 的说明）。有状态 provider 的下行帧由协议层的后台任务产出，
/// 流对象本身是通用的 `Box<dyn Stream>`，于是这里包一层只为**持有那个凭证** ——
/// 不读、不改、不缓存字节，透传语义逐字节不变。
///
/// 账号级连接凭证（`connections`）走**同一条规则**：流式时一起挂到流上，
/// 非流式时随本函数返回析构。两条凭证的生命周期因此完全一致，不需要各自
pub(in super::super) fn attach_slot(
    outcome: ForwardOutcome,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> ForwardOutcome {
    match outcome {
        ForwardOutcome::Stream { status, stream } => ForwardOutcome::Stream {
            status,
            stream: Box::new(SlotHoldingStream {
                inner: stream,
                _slot: slot.take(),
                // handoff 转移所有权：本栈帧的凭证随即失效（见其说明）
                _connection: connections.handoff(),
            }),
        },
        ForwardOutcome::Native(mut response) => {
            if let upstream::native::NativeBody::Stream(stream) = response.body {
                response.body = upstream::native::NativeBody::Stream(Box::new(SlotHoldingStream {
                    inner: stream,
                    _slot: slot.take(),
                    _connection: connections.handoff(),
                }));
            } else {
                drop(slot.take());
            }
            ForwardOutcome::Native(response)
        }
        other => {
            // 非流式：聚合已经完成，凭证在这里析构即放行（与无状态路径同）
            drop(slot.take());
            other
        }
    }
}

/// 只为一个目的存在的流包装：**持有在途槽位与连接计数两份凭证**（见 `attach_slot`）。
///
/// 逐项原样转发 `inner` 的每个 `Item`（含 `Err`），没有自己的缓冲与状态。
struct SlotHoldingStream {
    inner: Box<dyn futures::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + Unpin>,
    /// 凭证：本流被 drop（流跑完 / 客户端断开 / 服务退出）时析构并放行等待者
    _slot: Option<InFlightGuard>,
    /// 账号级连接凭证：同一时刻析构，把该账号的计数 -1
    _connection: ConnectionGuard,
}

impl futures::Stream for SlotHoldingStream {
    type Item = Result<bytes::Bytes, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use futures::StreamExt;
        // 字段全是 Unpin（Box / Option），自身即 Unpin，get_mut 安全
        self.get_mut().inner.poll_next_unpin(cx)
    }
}

/// 请求成功后的限额标记清理（含「已恢复可用」事件）。
///
/// 独立出来是因为成功路径在 401 刷新重试之后才到达，而那时 `target` 与
/// `session` 都还在作用域里 —— 抽成函数让「成功到底清了什么」一眼可见。
pub(in super::super) async fn cap_cleared(
    service: &UpstreamService,
    target: &RouteTarget,
    model: &str,
    model_label: &str,
    session: &Value,
    provider_id: &str,
) {
    let Some(account_id) = target.account_id.as_deref() else {
        return;
    };
    let store = service.store.clone();
    let id = account_id.to_string();
    let wire_model = model.to_string();
    let cleared = crate::server::core::blocking::run(move || {
        let cooldown = store.clear_policy_cooldown(&id, &wire_model);
        let model_limit = store.clear_rate_limit(&id, &wire_model);
        (cooldown, model_limit)
    }).await;
    let Ok((cooldown, model_limit)) = cleared else {
        return;
    };
    let label = account_label(target.account.as_ref(), account_id, session);
    for message in recovered_event_messages(cooldown, model_limit, &label, model_label, provider_id) {
        rotate::report_limit_event(
            "info",
            &message,
            None,
            Some(&label),
            model,
            None,
            0,
            0,
            None,
            provider_id,
        );
    }
}

/// 请求成功后要上报的恢复事件文案：清掉几样就报几条。
///
/// 共享冷却挡的是这一家的全部账号，解除它不是「这个账号恢复了」；整家的条目
/// （`@provider`）说的是「对全部模型的那一条」——按模型的共享条目或账号级冷却
/// 可能还在，不说全部模型都可用。
pub(in super::super) fn recovered_event_messages(
    cleared: ClearedCooldown,
    model_limit: bool,
    label: &str,
    model_label: &str,
    provider: &str,
) -> Vec<String> {
    let mut messages = Vec::new();
    if cleared.account || model_limit {
        messages.push(format!("账号「{label}」对模型 {model_label} 已恢复可用"));
    }
    let provider = crate::server::core::providers::label_of(provider);
    if cleared.provider {
        messages.push(format!(
            "提供商「{provider}」对全部模型的共享冷却已解除（账号「{label}」请求成功）"
        ));
    }
    if cleared.model {
        messages.push(format!(
            "提供商「{provider}」对模型 {model_label} 的共享冷却已解除（账号「{label}」请求成功）"
        ));
    }
    messages
}

/// 上游请求体里的模型名（缺失/非字符串给空串，与改造前一致）
pub(in super::super) fn model_of(body: &Value) -> String {
    body.get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 限额事件的模型文案：以**上游真名**为主读数。
///
/// 冷却键是上游真名，账号页的「限流」列读的也是它 —— 日志若打印请求名，
/// 就会出现「日志说 `gpt-5.6-luna`、账号页说 `deepseek-v4.1-flash`」这种
/// 看起来像记错账号的分歧。所以两者都用真名，仅在请求名不同（映射生效）时
/// 补一段 `请求名 →` 前缀，用户仍能对上「我刚发的那个名字」。
pub(in super::super) fn limit_model_label(requested: &str, wire: &str) -> String {
    let requested = requested.trim();
    let wire = wire.trim();
    if wire.is_empty() {
        // 没有真名（请求体没带 model）：退回请求名，与改造前逐字一致
        return if requested.is_empty() { "(默认)".to_string() } else { requested.to_string() };
    }
    if requested.is_empty() || requested.eq_ignore_ascii_case(wire) {
        return wire.to_string();
    }
    format!("{requested} → {wire}")
}

/// 下发帧的改写策略：能力位由适配器回答，全局开关由配置回答，通用层不出现
/// provider 分支。
///
///   - model 名回写：小浣熊 / AutoClaw / Cline 的上游会回自己的内部名，
///     见插件的 `raccoon` 实现与 `sse.rs` 的模块头；
///   - 丢弃保活换行分片：WorkBuddy / AutoClaw 上游会在正文分片之间
///     插一帧只含换行的 content（实测口径见 `sse::is_newline_keepalive`），
///     **且**要把 `stripNewlineKeepalive` 开关打开（默认关，见
///     `config::KEY_STRIP_NEWLINE_KEEPALIVE`）—— 装配规则与两位的先后关系
///     写在 [`upstream::sse::FramePolicy::assembled`]。
///
/// 其余 provider（以及没开开关的本两家）在未发生模型映射且未走路由分组时
/// 得到全关的 `FramePolicy`，下发帧逐字节不变（workbuddy 那条「透传逐字节不变」
/// 的硬要求只在开关打开或实际发生映射/分组改名时让路）；一旦走了路由分组或
/// 映射改名（`model != wire_model`），则统一将响应中的 `model` 回写为客户端
/// 请求名，与自定义渠道及原生协议转发保持同口径。
pub(in super::super) fn frame_policy_of(
    adapter: &dyn ProviderAdapter,
    model: &str,
    wire_model: &str,
    is_routing_group: bool,
) -> upstream::sse::FramePolicy {
    upstream::sse::FramePolicy::assembled(
        resolve_model_rewrite(adapter.sse_model_rewrite(), model, wire_model, is_routing_group),
        adapter.sse_strip_newline_chunks(),
        crate::server::config::strip_newline_keepalive(),
    )
}

fn resolve_model_rewrite(
    adapter_rewrite: bool,
    model: &str,
    wire_model: &str,
    is_routing_group: bool,
) -> Option<upstream::sse::ModelRewrite> {
    let mapped = !model.is_empty() && !wire_model.is_empty() && model != wire_model;
    let grouped = !model.is_empty() && is_routing_group;
    (adapter_rewrite || grouped || mapped)
        .then(|| upstream::sse::ModelRewrite { requested: model.to_string() })
}

#[cfg(test)]
pub(super) async fn send_with_retry(
    adapter: &dyn ProviderAdapter, transport: &TransportRequest, budget: &mut RetryBudget,
    capture: Option<&crate::server::core::debug_traffic::TrafficCapture>,
    telemetry: &std::sync::Arc<upstream::usage::RequestTelemetry>, _degraded: bool,
    images: Option<crate::server::core::providers::images::ImageResponseKind>,
    network: Option<&crate::server::core::providers::policy::NetworkPolicy>,
) -> Result<upstream::images::ImageResponse, OutboundFailure> {
    upstream::error_policy_send::send_with_retry(adapter, transport, budget, capture, telemetry, images, network).await
}

#[cfg(test)]
pub(super) fn replay_blocked_failure(error: GatewayError) -> OutboundFailure {
    OutboundFailure {
        class: UpstreamErrorClass::Fatal {
            status: u16::try_from(error.status_code).unwrap_or(502),
            message: error.message.clone(), upstream_code: error.upstream_code,
        },
        error, stop: true, policy: Default::default(),
    }
}

/// 手动终止在 `send_with_retry` 里的返回形态（见 [`cancelled_error`] 的说明：
/// 调用方按令牌判定，不读这里的 `class`）。
#[cfg(test)]
pub(super) fn cancelled_failure() -> OutboundFailure {
    OutboundFailure {
        class: UpstreamErrorClass::Fatal {
            status: cancellation::MANUAL_TERMINATED_STATUS as u16,
            message: cancellation::MANUAL_TERMINATED.to_string(),
            upstream_code: None,
        },
        error: cancellation::cancelled_error(),
        stop: true,
        policy: Default::default(),
    }
}

/// 发一次上游请求；被手动终止时**立即**放弃等待（不等响应头超时）。
///
/// 上游连接随 future 被丢弃而关闭（与客户端断开时的取消是同一机制），
/// 错误文案直接用手动终止的原文 —— 它不会被当成传输失败重试（调用方在
/// 传输失败分支的最前面查令牌）。
#[cfg(test)]
pub(super) async fn send_or_cancel(
    network: &mut upstream::network_fallback::Fallback,
    telemetry: &crate::server::core::upstream::usage::RequestTelemetry,
) -> Result<reqwest::Response, upstream::request::UpstreamRequestError> {
    let Some(token) = telemetry.cancel_token() else {
        return network.send().await;
    };
    tokio::select! {
        result = network.send() => result,
        _ = token.cancelled() => Err(upstream::request::UpstreamRequestError {
            message: cancellation::MANUAL_TERMINATED.to_string(),
            reason: cancellation::MANUAL_TERMINATED.to_string(),
            safe_to_retry: false,
            network_failure: false,
        }),
    }
}

/// 拒答落到客户端时的错误形态。
///
/// ── 为什么配额型是 429 而内容型仍是 502 ───────────────────────
/// 配额型：**本账号的额度用完了** —— 同号重试无用，但等窗口重置后同一份请求
/// 大概率能成。这正是 429 + `Retry-After` 的语义（与 Trae 的
/// `SoftRate | PlanLimit → 429` 同一口径），客户端据此退避而不是放弃。
/// 内容型：**这份内容被上游拦了**，换一家也会被拦；回 429 等于让客户端按退避
/// 重试同一份内容 —— 那是骗它排队。所以保持 502，文案里说的是「改内容或换服务商」。
///
/// `reset_at > 0` 才挂 `Retry-After`：算不出恢复时刻就不给头（见
/// `GatewayError::with_retry_after_seconds` 的说明）。
#[cfg(test)]
pub(super) fn quota_refusal_error(client_text: String, reset_at: i64, is_quota: bool) -> GatewayError {
    if !is_quota {
        return GatewayError::with_status(502, client_text);
    }
    let error = GatewayError::with_status(429, client_text);
    let seconds = (reset_at - logging::now_ms()) / 1000;
    if seconds > 0 {
        error.with_retry_after_seconds(seconds as u64)
    } else {
        error
    }
}

#[cfg(test)]
pub(super) mod local_failure {
    //! 「本机就发不出去」这一条在编排层的两条判据。
    //!
    //! 顺延链本身（构造期失败 → 换下一个候选家）要真实的账号与选路，留给生产
    //! 对拍（NAS 上 -14 与 -15 的 `attempts` 差异就是它的证据）。这里钉的是两个
    //! 容易被顺手改掉的口径。

    use crate::server::core::providers::readiness;
    use super::super::budget::TRANSIENT_RETRY_STATUSES;
    use super::super::budget::direct_switch_status;

    #[test]
    fn a_local_failure_is_never_resent_in_place() {
        // 556 不在瞬时名单里：原地重发的第二次与第一次必然得到同一个失败
        // （令牌池不会因为多等 5 秒就有货），而每一次重发都要客户端多等一个间隔。
        assert!(
            !TRANSIENT_RETRY_STATUSES.contains(&readiness::LOCAL_PRECONDITION_STATUS),
            "本地前置条件的出路只有换号一条"
        );
        // 对照组：上游真的 503 仍然原地重发 —— 别把这条名单整块清空
        assert!(TRANSIENT_RETRY_STATUSES.contains(&503));
    }

    #[test]
    fn the_local_status_is_not_a_user_configurable_switch_code() {
        // 「指定错误码直接换号」名单是用户配的（默认 402）。556 不该依赖它：
        // 用户把名单清空也挡不住本地失败换号，反过来用户点名 556 也不该有额外效果。
        // 这条用例的存在是为了让「改成走名单」这个念头先撞上说明。
        assert!(!direct_switch_status(i64::from(readiness::LOCAL_PRECONDITION_STATUS)));
    }

    #[test]
    fn a_quota_refusal_reaches_the_client_as_429_with_the_wait_it_knows() {
        // 配额拒答：客户端要能据此**退避**，所以 429 +（已知时）`Retry-After`。
        // 留出 500ms 余量避免线程调度跨毫秒导致 89_999 / 1000 截断成 89。
        let now = crate::server::logging::now_ms();
        let error = super::quota_refusal_error("配额拒绝".to_string(), now + 90_500, true);
        assert_eq!(429, error.status_code);
        assert_eq!(Some(90), error.retry_after_secs);
        // 算不出恢复时刻（0）：仍然是 429，但**不带头** —— 不给编造的等待时长
        let unknown = super::quota_refusal_error("配额拒绝".to_string(), 0, true);
        assert_eq!(429, unknown.status_code);
        assert_eq!(None, unknown.retry_after_secs);
        // 已过的恢复时刻同理（冷却已失效），不给一个负数/零头
        let stale = super::quota_refusal_error("配额拒绝".to_string(), now - 60_000, true);
        assert_eq!(None, stale.retry_after_secs);
    }

    #[test]
    fn a_content_refusal_stays_502_so_clients_do_not_queue_on_the_same_body() {
        // 内容型：换一家也会被拦 ⇒ 不能用「等一会儿再来」的语义骗客户端排队。
        let now = crate::server::logging::now_ms();
        let error = super::quota_refusal_error("内容拒答".to_string(), now + 90_000, false);
        assert_eq!(502, error.status_code);
        assert_eq!(None, error.retry_after_secs, "内容型不该带 Retry-After");
    }

    #[test]
    fn model_rewrite_matches_mapping_and_group_rules() {
        // 未映射、非分组、适配器未声明回写：保持 None（逐字节透传）
        assert!(super::resolve_model_rewrite(false, "GLM-5.3-Flash", "GLM-5.3-Flash", false).is_none());
        // 普通模型映射（请求名 != 上游真名）：回写为客户端请求名
        assert_eq!(
            super::resolve_model_rewrite(false, "deepseek-v4.1-flash-1017", "GLM-5.3-Flash", false)
                .map(|r| r.requested)
                .as_deref(),
            Some("deepseek-v4.1-flash-1017"),
        );
        // 仅大小写不同的别名映射：同样回写为客户端请求名
        assert_eq!(
            super::resolve_model_rewrite(false, "glm-5.3-flash", "GLM-5.3-Flash", false)
                .map(|r| r.requested)
                .as_deref(),
            Some("glm-5.3-flash"),
        );
        // 路由分组：即使上游同名也回写为请求名
        assert_eq!(
            super::resolve_model_rewrite(false, "my-group", "my-group", true)
                .map(|r| r.requested)
                .as_deref(),
            Some("my-group"),
        );
        // 适配器显式声明回写（如小浣熊/AutoClaw/Cline）：即使未映射也回写
        assert_eq!(
            super::resolve_model_rewrite(true, "glm-5", "glm-5", false)
                .map(|r| r.requested)
                .as_deref(),
            Some("glm-5"),
        );
        // 边界防护：请求模型名或上游模型名为空时不误触发映射回写
        assert!(super::resolve_model_rewrite(false, "", "GLM-5.3-Flash", false).is_none());
        assert!(super::resolve_model_rewrite(false, "deepseek-v4.1-flash-1017", "", false).is_none());
        assert!(super::resolve_model_rewrite(false, "", "GLM-5.3-Flash", true).is_none());
    }
}
