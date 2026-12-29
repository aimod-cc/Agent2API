//! 同协议发送只在原生体上修改路由参数，不复用有损的 Chat 历史。

use serde_json::Value;

use crate::server::core::prompt::PromptMode;
use crate::server::core::protocol::native::{NativeRequest, WireProtocol};
use crate::server::errors::GatewayError;

use super::payload::ProviderContext;

pub(super) fn filter_candidates(
    ctx: &ProviderContext<'_>,
    mut candidates: Vec<String>,
) -> Result<Vec<String>, GatewayError> {
    let Some(native) = ctx.native.filter(|native| native.requires_native()) else {
        return Ok(candidates);
    };
    let requested = ctx
        .direct_model
        .as_deref()
        .unwrap_or_else(|| ctx.body["model"].as_str().unwrap_or(""));
    candidates.retain(|provider| {
        crate::server::core::custom_providers::effective_protocol_for(provider, Some(requested))
            .as_deref()
            .and_then(WireProtocol::from_provider)
            == Some(native.protocol)
            || crate::server::core::providers::subscriptions::native_protocol(provider) == Some(native.protocol)
            || crate::server::core::plugin_host::script::native::protocol(provider, requested) == Some(native.protocol)
            || crate::server::core::plugin_host::script::native::has_protocol(provider, native.protocol)
    });
    if candidates.is_empty() {
        return Err(GatewayError::bad_request(format!(
            "当前请求需要原生 {} 上游，但当前权限和路由范围内没有对应出口：{}",
            native.protocol.as_str(),
            native.translation_error.as_deref().unwrap_or("无法转换"),
        ))
        .with_code("native_protocol_required"));
    }
    Ok(candidates)
}

pub(super) fn eligible(
    ctx: &ProviderContext<'_>,
    provider: &str,
    account: Option<&Value>,
) -> Result<bool, GatewayError> {
    let Some(native) = ctx.native else {
        return Ok(false);
    };
    let requested = ctx
        .direct_model
        .as_deref()
        .or_else(|| account.and_then(crate::server::core::routing_groups::candidate_model))
        .or_else(|| ctx.body.get("model").and_then(Value::as_str))
        .unwrap_or("");
    let protocol = crate::server::core::custom_providers::effective_protocol_for(provider, Some(requested))
        .as_deref()
        .and_then(WireProtocol::from_provider);
    let same = protocol == Some(native.protocol);
    if native.requires_native() && !same {
        return Err(GatewayError::bad_request(format!(
            "当前请求包含只能由原生 {} 接口处理的字段，不能转发到其他协议：{}",
            native.protocol.as_str(),
            native.translation_error.as_deref().unwrap_or("无法转换"),
        ))
        .with_code("native_protocol_required"));
    }
    Ok(same)
}

pub(super) fn prepare(
    ctx: &ProviderContext<'_>,
    native: &NativeRequest,
    provider: &str,
    account: Option<&Value>,
    degraded: bool,
) -> Result<super::payload::SendBody<'static>, GatewayError> {
    let mut body = native.routed(ctx.body);
    if native.protocol == WireProtocol::Chat
        && super::stop_normalize::normalize_stop_in_place(&mut body)
    {
        crate::server::logging::verbose(
            "[Upstream]",
            &format!("停止词形态归一：已将原生 Chat 顶层 stop 整理为上游兼容形态 provider={provider}"),
        );
    }
    if ctx.compact_routed || ctx.title_routed {
        crate::server::core::compact_routing::parameters::clear_source_reasoning(&mut body);
    }
    let requested = ctx.body.get("model").and_then(Value::as_str).unwrap_or("").trim();
    let candidate = account.and_then(crate::server::core::routing_groups::candidate_model);
    let wire_model = resolve_wire_model(
        requested,
        ctx.direct_model.as_deref(),
        candidate,
        |model| {
            crate::server::core::providers::catalog::wire_target_for_provider(
                model, provider, account,
            )
            .model
        },
        |model| {
            crate::server::core::providers::catalog::direct_wire_target_for_provider(
                model, provider,
            )
            .model
        },
    );
    let prompt_upstream_model = if ctx.direct_model.is_some() || candidate.is_some() {
        wire_model.clone()
    } else if crate::server::core::custom_providers::is_custom_provider_id(provider) {
        crate::server::core::providers::catalog::effective_upstream_model(
            requested, provider, account,
        )
    } else {
        wire_model.clone()
    };
    let preserve_content = native.protocol == WireProtocol::Anthropic;
    if preserve_content || native.requires_native() {
        // 第一轮的内容同样会被后续签名绑定，不能等出现签名才停止改写。
        if !ctx.preserve_system_prompt
            && ctx.prompt.for_provider(provider, &prompt_upstream_model).mode != PromptMode::Passthrough
            || ctx.sanitize.has_active_rules_for(provider)
            || ctx.image_compress.enabled
            || degraded
        {
            ctx.telemetry.note_attempt_notice(if preserve_content {
                "原生 Anthropic 转发保留提示词、消息与图片，跳过内容改写以保持思考签名连续性"
            } else {
                "原生服务端状态请求保留内容，不对已有会话进行内容改写"
            });
        }
    } else {
        let prompt = ctx.prompt.for_provider(provider, &prompt_upstream_model);
        if !ctx.preserve_system_prompt {
            apply_prompt(
                &mut body,
                native.protocol,
                prompt.mode,
                prompt.text_for(degraded),
                degraded,
            );
        }
        let sanitize_options = ctx.sanitize.options();
        if ctx.sanitize.applies_to(provider) {
            if let Some((next, hits)) = crate::server::core::sanitize::sanitize_native_body_with_options(
                &body,
                native.protocol,
                &ctx.sanitize.rules,
                sanitize_options,
            ) {
                body = next;
                ctx.telemetry.note_sensitive_hits(&hits);
            }
        }
        if let Some(plugin_rules) = ctx.sanitize.plugin_rules_for(provider) {
            if let Some((next, hits)) = crate::server::core::sanitize::sanitize_native_body_with_options(
                &body,
                native.protocol,
                &plugin_rules,
                sanitize_options,
            ) {
                body = next;
                ctx.telemetry.note_sensitive_hits(&hits);
            }
        }
        if ctx.image_compress.enabled {
            let stats = crate::server::core::blocking::in_place(|| {
                super::image_compress::compress_native_images(
                    &mut body,
                    native.protocol,
                    &ctx.image_compress,
                )
            });
            if stats.changed() {
                crate::server::logging::verbose(
                    "[Upstream]",
                    &format!(
                        "原生会话图片压缩：{} 张 provider={provider} {}KB -> {}KB",
                        stats.compressed,
                        stats.bytes_before / 1024,
                        stats.bytes_after / 1024,
                    ),
                );
            }
        }
    }
    if ctx.privacy.applies_to(provider) {
        match crate::server::core::privacy::mask_native_body(
            &body,
            native.protocol,
            &ctx.privacy,
            &ctx.privacy_vault,
        ) {
            crate::server::core::privacy::PrivacyBodyOutcome::Unchanged => {}
            crate::server::core::privacy::PrivacyBodyOutcome::Warned { hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
            }
            crate::server::core::privacy::PrivacyBodyOutcome::Masked { body: masked, hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
                if ctx.privacy.settings.reversible {
                    ctx.telemetry.mark_privacy_reversible();
                }
                body = masked;
            }
            crate::server::core::privacy::PrivacyBodyOutcome::Blocked { message, hits } => {
                ctx.telemetry.note_privacy_hits(&hits);
                return Err(GatewayError::bad_request(message).with_code("privacy_blocked"));
            }
        }
    }
    if !wire_model.is_empty() {
        body["model"] = wire_model.clone().into();
    }
    if ctx.compact_routed {
        let actual_model = if ctx.routing.group.is_some() || ctx.direct_model.is_some() {
            wire_model.clone()
        } else {
            crate::server::core::providers::custom::forward::cooldown_model(provider, &wire_model)
        };
        let limit = crate::server::core::routing_groups::catalog_model(provider, &actual_model)
            .and_then(|item| item.get("maxOutputTokens").and_then(Value::as_u64))
            .filter(|limit| *limit > 0);
        if let Some(limit) = limit {
            for key in ["max_tokens", "max_output_tokens"] {
                if body
                    .get(key)
                    .and_then(Value::as_u64)
                    .is_some_and(|value| value > limit)
                {
                    body[key] = limit.into();
                }
            }
            if native.protocol == WireProtocol::Gemini {
                for cfg_key in ["generationConfig", "generation_config"] {
                    if let Some(cfg) = body.get_mut(cfg_key).and_then(Value::as_object_mut) {
                        for max_key in ["maxOutputTokens", "max_output_tokens"] {
                            if cfg
                                .get(max_key)
                                .and_then(Value::as_u64)
                                .is_some_and(|value| value > limit)
                            {
                                cfg.insert(max_key.to_string(), limit.into());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(super::payload::SendBody {
        body: std::borrow::Cow::Owned(body),
        wire_model,
        wire_reasoning: None,
    })
}

fn resolve_wire_model(
    requested: &str,
    direct: Option<&str>,
    candidate: Option<&str>,
    resolve_alias: impl FnOnce(&str) -> String,
    resolve_candidate: impl FnOnce(&str) -> String,
) -> String {
    if let Some(model) = direct {
        return model.to_string();
    }
    if let Some(model) = candidate {
        return resolve_candidate(model);
    }
    resolve_alias(requested)
}

#[cfg(test)]
mod tests {
    use super::resolve_wire_model;

    #[test]
    fn native_requests_resolve_model_alias_before_forwarding() {
        let model = resolve_wire_model(
            "boer-deepseek-v4.1-flash-1214",
            None,
            None,
            |alias| {
                assert_eq!(alias, "boer-deepseek-v4.1-flash-1214");
                "deepseek-v4.1-flash".to_string()
            },
            |_| panic!("unexpected routed candidate"),
        );

        assert_eq!(model, "deepseek-v4.1-flash");
    }

    #[test]
    fn native_requests_keep_direct_model_and_resolve_routed_candidates() {
        let direct = resolve_wire_model(
            "alias",
            Some("direct-model"),
            None,
            |_| panic!("direct model should bypass alias resolution"),
            |_| panic!("direct model should bypass candidate resolution"),
        );
        assert_eq!(direct, "direct-model");

        let candidate = resolve_wire_model(
            "alias",
            None,
            Some("routed-model"),
            |_| panic!("routed candidate should bypass alias resolution"),
            |model| format!("{model}-catalog-id"),
        );
        assert_eq!(candidate, "routed-model-catalog-id");
    }

    #[test]
    fn native_requests_trim_requested_and_prefer_direct_over_candidate() {
        let direct = resolve_wire_model(
            "  alias  ",
            Some("direct-model"),
            Some("routed-model"),
            |_| panic!("direct model should bypass alias resolution"),
            |_| panic!("direct model should bypass candidate resolution"),
        );
        assert_eq!(direct, "direct-model");

        let trimmed = crate::server::core::providers::catalog::wire_target_for_provider(
            "  my-alias  ",
            "custom-native-test",
            None,
        )
        .model;
        assert_eq!(trimmed, "my-alias");

        let empty = resolve_wire_model(
            "   ".trim(),
            None,
            None,
            |alias| {
                assert_eq!(alias, "");
                String::new()
            },
            |_| panic!("unexpected routed candidate"),
        );
        assert_eq!(empty, "");
    }
}

fn apply_prompt(
    body: &mut Value,
    protocol: WireProtocol,
    mode: PromptMode,
    text: &str,
    degraded: bool,
) {
    if text.is_empty() || mode == PromptMode::Passthrough && !degraded {
        return;
    }
    let append = mode == PromptMode::Append && !degraded;
    if protocol == WireProtocol::Gemini {
        let Some(object) = body.as_object_mut() else {
            return;
        };
        let key = if object.contains_key("system_instruction")
            && !object.contains_key("systemInstruction")
        {
            "system_instruction"
        } else {
            "systemInstruction"
        };
        if append {
            match object.get_mut(key) {
                Some(Value::Object(sys)) => {
                    if let Some(parts) = sys.get_mut("parts").and_then(Value::as_array_mut) {
                        parts.push(serde_json::json!({ "text": text }));
                    } else {
                        sys.insert("parts".to_string(), serde_json::json!([{ "text": text }]));
                    }
                }
                _ => {
                    object.insert(
                        key.to_string(),
                        serde_json::json!({ "parts": [{ "text": text }] }),
                    );
                }
            }
        } else {
            object.insert(
                key.to_string(),
                serde_json::json!({ "parts": [{ "text": text }] }),
            );
        }
        return;
    }
    let key = match protocol {
        WireProtocol::Anthropic => "system",
        WireProtocol::Responses => "instructions",
        WireProtocol::Chat | WireProtocol::Gemini => return,
    };
    let Some(object) = body.as_object_mut() else {
        return;
    };
    if append {
        match object.get_mut(key) {
            Some(Value::String(current)) if !current.is_empty() => {
                current.push_str("\n\n");
                current.push_str(text);
            }
            Some(Value::Array(parts)) if protocol == WireProtocol::Anthropic => {
                parts.push(serde_json::json!({ "type": "text", "text": text }));
            }
            _ => {
                object.insert(key.to_string(), text.into());
            }
        }
    } else {
        object.insert(key.to_string(), text.into());
        if protocol == WireProtocol::Responses {
            if let Some(input) = object.get_mut("input").and_then(Value::as_array_mut) {
                input.retain(|item| {
                    !matches!(
                        item.get("role").and_then(Value::as_str),
                        Some("system" | "developer")
                    )
                });
            }
        }
    }
}
