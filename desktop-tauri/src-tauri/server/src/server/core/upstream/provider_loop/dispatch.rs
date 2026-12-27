use serde_json::{json, Value};

use crate::server::config;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::super as upstream;
use super::helpers::model_of;
use super::queue::attempt_queue;
use upstream::connections::ConnectionGuard;
use upstream::payload::ProviderContext;
use upstream::{ForwardOutcome, InFlightGuard, UpstreamService};

/// 成功转流式时移交给响应流。
/// 转发入口：在候选家的全部账号里按全局优先级逐个尝试。
///
/// `slot` 是在途槽位凭证（`&mut` 是因为它只在**成功转为流式**时才被取走，
/// 失败重试时仍由本函数持有；见 `InFlightGuard` 的说明）。
/// `connections` 同理是账号级活跃连接的凭证：本函数按选中的账号改绑它，
pub(in super::super) async fn forward_with_providers(
    service: &UpstreamService,
    ctx: ProviderContext<'_>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let model = model_of(ctx.body);
    if ctx.routing.group.is_some() {
        let mut by_reason = serde_json::Map::new();
        for entry in &ctx.routing.group_projection.blocked {
            let Some(state) = entry.get("state").and_then(Value::as_str) else { continue; };
            let count = by_reason.get(state).and_then(Value::as_u64).unwrap_or(0) + 1;
            by_reason.insert(state.to_string(), Value::from(count));
        }
        ctx.telemetry.set_route_decision(json!({ "scope": ctx.routing.scope, "configSnapshot": ctx.routing.json(),
            "strategy": ctx.routing.settings.strategy.as_str(), "sticky": ctx.routing.settings.sticky.as_str(),
            "ordered": [], "blocked": ctx.routing.group_projection.blocked.iter().take(12).collect::<Vec<_>>(),
            "blockedByReason": by_reason,
            "orderedTotal": ctx.routing.group_projection.accounts.len(), "blockedTotal": ctx.routing.group_projection.blocked.len() }));
    }
    // 候选家来自 `route_for_forward`（目录里没有这个模型名时会回落成默认
    // provider 一家；模型有家承载但全被禁用时**不回落**，见那个函数）——
    // 本函数是唯一消费方，日志也打在这里。
    //
    // 例外：`ignore_model_gate`（模型测试的直达跳）不走按模型路由 —— 被测的行
    // 可能还没启用（先测通、再决定启不启用是测试的用法），「全被关闭 → 空链」
    // 的门禁会把被测对象挡在门外。候选直接取 Key 白名单（测试恒带
    // `provider_only`，就是被钉住的那一家）；发送侧的按家改写照常走生产语义，
    // 关闭的默认绑定解析不出目标、名字原样直发，见 `ForwardRequest` 的说明。
    let candidates = if let Some(provider) = &ctx.direct_provider {
        vec![provider.clone()]
    } else if ctx.routing.group.is_some() {
        if ctx.images.is_some() { return Err(GatewayError::bad_request("对话路由组不能用于图片生成")); }
        if ctx.embeddings { return Err(GatewayError::bad_request("对话路由组不能用于嵌入向量请求")); }
        if ctx.rerank { return Err(GatewayError::bad_request("对话路由组不能用于重排请求")); }
        if ctx.decision.is_some() { return Err(GatewayError::bad_request("对话路由组不能用于决策评估请求")); }
        if ctx.tts { return Err(GatewayError::bad_request("对话路由组不能用于语音合成请求")); }
        if ctx.transcription { return Err(GatewayError::bad_request("对话路由组不能用于语音转写请求")); }
        ctx.routing.providers(Vec::new())
    } else if ctx.ignore_model_gate {
        ctx.key_scope
            .map(crate::server::core::key_scope::KeyScope::allowed_provider_ids)
            .unwrap_or_default()
    } else if let Some(operation) = ctx.images {
        ctx.routing.providers(crate::server::core::providers::images::operation_providers(&model, operation))
    } else if ctx.embeddings {
        ctx.routing.providers(crate::server::core::providers::embeddings::embedding_providers(&model))
    } else if ctx.tts {
        ctx.routing.providers(crate::server::core::providers::speech::speech_providers(&model))
    } else if ctx.transcription {
        ctx.routing.providers(crate::server::core::providers::transcription::transcription_providers(&model))
    } else if ctx.rerank {
        ctx.routing.providers(crate::server::core::providers::rerank::rerank_providers(&model))
    } else if ctx.decision.is_some() {
        ctx.routing.providers(crate::server::core::providers::decisions::decision_providers(&model))
    } else {
        let available = crate::server::core::providers::catalog::forwarding_providers(&model);
        // 压缩目标在入口校验后被删除时应报错，不能落到普通请求的默认提供商兜底。
        let available = if !ctx.compact_routed && available.is_empty() && crate::server::core::providers::catalog::providers_for_model(&model).is_empty() {
            vec![crate::server::core::providers::DEFAULT_PROVIDER_ID.to_string()]
        } else { available };
        ctx.routing.providers(available)
    };
    let candidates: Vec<_> = if ctx.images.is_some()
        || ctx.embeddings
        || ctx.tts
        || ctx.transcription
        || ctx.rerank
        || ctx.decision.is_some()
        || ctx.routing.group.is_some()
    {
        candidates
    } else {
        candidates.into_iter().filter(|provider| {
            !crate::server::core::providers::images::provider_model_is_image(provider, &model)
                && !crate::server::core::providers::embeddings::provider_model_is_embedding(provider, &model)
                && !crate::server::core::providers::speech::provider_model_is_speech(provider, &model)
                && !crate::server::core::providers::transcription::provider_model_is_transcription(provider, &model)
                && !crate::server::core::providers::rerank::provider_model_is_rerank(provider, &model)
                && !crate::server::core::providers::decisions::provider_model_is_decision(provider, &model)
        }).collect()
    };
    if !ctx.compact_routed && ctx.routing.group.is_none() && crate::server::core::providers::catalog::providers_for_model(&model).is_empty() {
        logging::verbose(
            "[Upstream]",
            &format!(
                "模型 {} 不在聚合目录中，按默认提供商转发",
                if model.is_empty() { "(未指定)" } else { &model },
            ),
        );
    }
    if candidates.is_empty() {
        if ctx.routing.group.is_some() {
            return Err(GatewayError::with_status(503, "此路由组没有参与成员，请在路由页加入模型；未回退全局或默认提供商").with_code("route_empty"));
        }
        // 空链有两条来源（见 `route_for_forward`）：注册表里连默认 provider 都
        // 没有，或者这个名字的承载家**全被关闭**（那时不回落默认家）。后者是
        // 用户可操作的，文案要指出去哪儿改，不能只说「没有可用的提供商」。
        if crate::server::core::providers::catalog::model_blocked_everywhere(&model) {
            return Err(GatewayError::with_status(
                404,
                format!(
                    "模型已在网关中关闭: {model}。完整列表见 GET /v1/models"
                ),
            )
            .with_code("model_not_found"));
        }
        if let Some(profile) = &ctx.routing.profile {
            let hint = if !ctx.routing.scope.is_empty() {
                "请在路由页该模型的独立配置中添加或启用提供商"
            } else if profile.scope() == config::RoutingProviderScope::Selected {
                "请在路由页「全局配置 → 参与范围」中改为自动参与，或将提供商加入指定名单"
            } else {
                "请在路由页「全局配置」中恢复已停用的提供商"
            };
            return Err(GatewayError::with_status(
                503,
                format!("模型 {model} 没有可参与转发的提供商：当前路由的参与范围将候选全部排除。{hint}"),
            ));
        }
        if ctx.compact_routed {
            return Err(GatewayError::with_status(404, format!(
                "压缩目标模型 {model} 已不可用，未回退默认提供商或原模型"
            )).with_code("model_not_found"));
        }
        return Err(GatewayError::new("没有可用的提供商，无法转发"));
    }
    // ── Key 的可用提供商白名单（R9，参考 OmniProxy 的 `filterRoutesForKey`）──
    // 位置照抄 OmniProxy：**在候选链与选路之间**过滤 —— 候选链仍然是「哪些家
    // 能提供这个模型」（能力事实），白名单只把其中不被允许的那几家剔除。
    // 过滤与「全被排除时的错误」都在 `filter_by_key_scope` 里（它要能提前返回
    // 错误，所以返回 Result）。
    let candidates = filter_by_key_scope(
        candidates,
        ctx.key_scope,
        &model,
        &service.store,
        ctx.routing.group.is_some(),
    )?;
    let candidates = upstream::native_payload::filter_candidates(&ctx, candidates)?;
    let candidates = filter_by_privacy_unsupported_endpoint(&ctx, candidates)?;
    // 候选链已是 id 空间（`route_for_forward` 的返回值，见 router 的模块头）：
    // 内置家与自定义家的 id 同列，自定义 id 直接透传给选路与分派。
    let provider_ids: Vec<&str> = candidates.iter().map(String::as_str).collect();
    // 映射扩池的提示：链比本名承载家长，说明追加了映射的提供商（选路顺序仍是
    // 原生优先）。用户看到请求落到映射家时，这里与发送侧的改写日志对得上。
    let with_mapping = crate::server::core::model_rules::shared()
        .mappings_of(&model)
        .len() > 0;
    logging::verbose(
        "[Upstream]",
        &format!(
            "候选提供商 {}（按账号全局优先级选路{}）",
            provider_ids.join(" / "),
            if with_mapping { "，含映射" } else { "" },
        ),
    );
    if ctx.images.is_none()
        && !ctx.embeddings
        && !ctx.tts
        && !ctx.transcription
        && !ctx.rerank
        && ctx.decision.is_none()
        && ctx.pinned_account.is_none()
        && !ctx.ignore_model_gate
        && !ctx.compact_routed
        && !ctx.title_routed
        && !ctx.routing.requires_account()
        && ctx.direct_provider.is_none()
        && ctx.vision.is_none()
    {
        let group_id = ctx.routing.group.as_ref().map(|group| group.id.as_str());
        if let Some(parallel) = ctx.parallel_policy.settings.resolve_for(group_id, &model) {
            if let Some(outcome) = upstream::parallel_loop::try_forward_parallel(
                service,
                &ctx,
                &provider_ids,
                &parallel,
                slot,
                connections,
            )
            .await?
            {
                return Ok(outcome);
            }
        }
    }
    crate::server::core::plugin_host::account_egress::scope(
        ctx.telemetry,
        attempt_queue(service, &ctx, &provider_ids, slot, connections),
    ).await
}

/// 按网关 Key 的**可用提供商**白名单过滤候选链（R9，照抄 OmniProxy 的
/// `filterRoutesForKey` 在「候选链与选路之间」的位置）。
///
/// 不把这个过滤塞进 `route_for_forward`：那个函数的返回值还背着别的语义
///（「未知模型」与「全被禁用」的区分，见它的模块头），而白名单是**逐请求**的
/// 东西，混进去会让「路由结果」变成与请求相关的量。
///
/// 候选链是 id 空间（内置家 + 自定义家同列）：`KeyScope` 的提供商白名单本来
/// 就是 id 字符串数组（见 `core::key_scope`），两种 id 直接可比 —— 自定义 id
/// 在这里不需要任何转换，勾了就放行、没勾就被剔除，与内置家同一判据。
///
/// ── 白名单把候选全部排除时给一条**可读错误**（本需求明确要求的一条）──
/// 照抄 OmniProxy「空候选必有明确 404」的做法（它那里也是
/// `fail(res, ..., 404, 'model_not_found')`），但文案要点出真正的原因：
/// 不是模型不存在，而是这把 Key 不允许提供它的那些家 —— 后者会让人去查
/// 「模型管理」页的启停，而真正要改的是 Key 的可用提供商。
///
/// 与同文件其它错误路径一样：**绝不静默失败、绝不 panic**
///（release 是 panic=abort，落到那个分支会带走整个桌面应用）。
pub(super) fn filter_by_key_scope(
    candidates: Vec<String>,
    scope: Option<&crate::server::core::key_scope::KeyScope>,
    model: &str,
    store: &crate::server::core::account_store::AccountStore,
    is_routing_group: bool,
) -> Result<Vec<String>, GatewayError> {
    let Some(scope) = scope.filter(|scope| scope.restricts_providers() || scope.restricts_accounts()) else {
        // 没有 scope / 提供商与账号维度均不限制 —— 原样放行
        return Ok(candidates);
    };
    let mut kept = candidates;
    if scope.restricts_providers() {
        kept.retain(|id| scope.allows_provider(id));
        if kept.is_empty() {
            logging::console_line(
                "[Security]",
                &format!(
                    "🚫 请求被网关 Key 的可用提供商拒绝: 模型 {model}（{}）",
                    scope.describe()
                ),
            );
            return Err(GatewayError::with_status(
                404,
                format!(
                    "模型 '{model}' 不可用：提供它的提供商都不在这把网关 Key 的可用提供商列表里（{}）",
                    scope.describe()
                ),
            )
            .with_code("model_not_found"));
        }
    }
    if !is_routing_group && scope.restricts_accounts() {
        let allowed_providers: std::collections::HashSet<String> = store
            .routing_snapshot()
            .accounts
            .iter()
            .filter(|account| {
                crate::server::core::routing::account_id(account)
                    .is_some_and(|id| scope.allows_account(id))
            })
            .map(|account| {
                crate::server::core::routing::provider_of(account).to_ascii_lowercase()
            })
            .collect();
        kept.retain(|id| allowed_providers.contains(&id.to_ascii_lowercase()));
        if kept.is_empty() {
            logging::console_line(
                "[Security]",
                &format!(
                    "🚫 请求被网关 Key 的指定账号拒绝: 模型 {model}（{}）",
                    scope.describe()
                ),
            );
            return Err(GatewayError::with_status(
                404,
                format!(
                    "模型 '{model}' 不可用：提供它的账号都不在这把网关 Key 的指定账号列表里（{}）",
                    scope.describe()
                ),
            )
            .with_code("model_not_found"));
        }
    }
    Ok(kept)
}

fn privacy_unsupported_endpoint_message(ctx: &ProviderContext<'_>) -> Option<&'static str> {
    match ctx.images {
        Some(crate::server::core::providers::images::ImageOperation::Generate) => {
            Some("隐私脱敏已开启，图片生成接口不支持本地脱敏，未转发")
        }
        Some(crate::server::core::providers::images::ImageOperation::Edit) => {
            Some("隐私脱敏已开启，图片编辑接口不支持本地脱敏，未转发")
        }
        None if ctx.embeddings => {
            Some("隐私脱敏已开启，嵌入（Embeddings）接口不支持本地脱敏，未转发")
        }
        None if ctx.rerank => {
            Some("隐私脱敏已开启，重排（Rerank）接口不支持本地脱敏，未转发")
        }
        None if ctx.decision.is_some() => {
            Some("隐私脱敏已开启，决策评估（Decisions / System One）接口不支持本地脱敏，未转发")
        }
        None => None,
    }
}

fn filter_non_chat_privacy_candidates(
    privacy: &crate::server::core::privacy::CompiledPrivacySettings,
    unsupported_message: Option<&'static str>,
    candidates: Vec<String>,
) -> Result<Vec<String>, GatewayError> {
    let Some(message) = unsupported_message else {
        return Ok(candidates);
    };
    if !privacy.settings.enabled {
        return Ok(candidates);
    }
    let allowed: Vec<String> = candidates
        .into_iter()
        .filter(|provider| !privacy.applies_to(provider))
        .collect();
    if allowed.is_empty() {
        return Err(GatewayError::bad_request(message).with_code("privacy_unsupported_endpoint"));
    }
    Ok(allowed)
}

fn filter_by_privacy_unsupported_endpoint(
    ctx: &ProviderContext<'_>,
    candidates: Vec<String>,
) -> Result<Vec<String>, GatewayError> {
    filter_non_chat_privacy_candidates(
        &ctx.privacy,
        privacy_unsupported_endpoint_message(ctx),
        candidates,
    )
}

#[cfg(test)]
mod tests {
    use super::filter_non_chat_privacy_candidates;
    use crate::server::core::privacy::{
        CompiledPrivacySettings, PrivacyProviderMode, PrivacySettings,
    };

    const DECISION_MSG: &str =
        "隐私脱敏已开启，决策评估（Decisions / System One）接口不支持本地脱敏，未转发";

    fn compile_privacy(
        enabled: bool,
        provider_mode: PrivacyProviderMode,
        providers: &[&str],
    ) -> CompiledPrivacySettings {
        CompiledPrivacySettings::compile(PrivacySettings {
            enabled,
            provider_mode,
            providers: providers.iter().map(|id| (*id).to_string()).collect(),
            ..PrivacySettings::default()
        })
        .expect("测试隐私配置应有效")
    }

    #[test]
    fn exclude_mode_filters_to_excluded_providers() {
        let privacy = compile_privacy(true, PrivacyProviderMode::Exclude, &["typesafe"]);

        let allowed = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["typesafe".to_string()],
        )
        .expect("排除脱敏的提供商应放行");
        assert_eq!(allowed, vec!["typesafe"]);

        let mixed = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["openai".to_string(), "typesafe".to_string()],
        )
        .expect("混合候选应只保留排除脱敏的提供商");
        assert_eq!(mixed, vec!["typesafe"]);

        let err = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["openai".to_string()],
        )
        .expect_err("全部启用脱敏的候选应被拒绝");
        assert_eq!(err.status_code, 400);
        assert_eq!(err.code.as_deref(), Some("privacy_unsupported_endpoint"));
    }

    #[test]
    fn include_mode_filters_to_unlisted_providers() {
        let privacy = compile_privacy(true, PrivacyProviderMode::Include, &["openai"]);

        let allowed = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["typesafe".to_string()],
        )
        .expect("未纳入脱敏名单的提供商应放行");
        assert_eq!(allowed, vec!["typesafe"]);

        let err = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["openai".to_string()],
        )
        .expect_err("纳入脱敏名单的提供商应被拒绝");
        assert_eq!(err.status_code, 400);
        assert_eq!(err.code.as_deref(), Some("privacy_unsupported_endpoint"));
    }

    #[test]
    fn disabled_privacy_keeps_all_candidates() {
        let privacy = compile_privacy(false, PrivacyProviderMode::Exclude, &[]);
        let kept = filter_non_chat_privacy_candidates(
            &privacy,
            Some(DECISION_MSG),
            vec!["openai".to_string(), "typesafe".to_string()],
        )
        .expect("关闭脱敏时应原样放行");
        assert_eq!(kept, vec!["openai", "typesafe"]);
    }

    #[test]
    fn chat_endpoint_keeps_all_candidates_when_privacy_enabled() {
        let privacy = compile_privacy(true, PrivacyProviderMode::Exclude, &[]);
        let kept = filter_non_chat_privacy_candidates(
            &privacy,
            None,
            vec!["openai".to_string(), "typesafe".to_string()],
        )
        .expect("对话类接口应原样放行");
        assert_eq!(kept, vec!["openai", "typesafe"]);
    }
}
