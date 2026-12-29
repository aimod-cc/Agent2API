//! GitHub Copilot 出站请求构造：按 `supported_endpoints` 分流 Chat / Responses / Anthropic。

use axum::http::HeaderMap;
use serde_json::{json, Value};

use crate::server::core::model_rules;
use crate::server::core::protocol::{
    anthropic_outbound::anthropic_request_from_chat,
    responses_outbound::responses_request_from_chat,
    strip_internal_fields,
};
use crate::server::core::providers::adapter::{ChatRequestPlan, ReasoningPatch, UpstreamResponse};
use crate::server::errors::GatewayError;

use super::{
    account::{self, Tokens},
    http, models, ID,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EndpointKind {
    Chat,
    Responses,
    Anthropic,
}

fn pick_endpoint(catalog: Option<&Value>) -> EndpointKind {
    let Some(list) = catalog
        .and_then(|item| item.get("supported_endpoints"))
        .and_then(Value::as_array)
    else {
        return EndpointKind::Chat;
    };
    let eps: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    if eps.is_empty() {
        return EndpointKind::Chat;
    }
    if eps
        .iter()
        .any(|ep| matches!(*ep, "/chat/completions" | "/v1/chat/completions"))
    {
        return EndpointKind::Chat;
    }
    if eps.iter().any(|ep| *ep == "/responses" || *ep == "/v1/responses") {
        return EndpointKind::Responses;
    }
    if eps
        .iter()
        .any(|ep| *ep == "/v1/messages" || *ep == "/messages")
    {
        return EndpointKind::Anthropic;
    }
    EndpointKind::Chat
}

fn is_agent_initiator(messages: &[Value]) -> bool {
    messages.iter().any(|msg| {
        let role = account::text(msg, &["role"]);
        if matches!(role, "assistant" | "tool") {
            return true;
        }
        msg.get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts.iter().any(|part| {
                    matches!(account::text(part, &["type"]), "tool_result" | "tool_use")
                })
            })
    })
}

fn has_vision_content(messages: &[Value]) -> bool {
    messages.iter().any(|msg| {
        msg.get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts.iter().any(|part| {
                    matches!(
                        account::text(part, &["type"]),
                        "image_url" | "input_image" | "image"
                    )
                })
            })
    })
}

pub(super) fn chat(
    account_val: &Value,
    body: &Value,
    _client_headers: &HeaderMap,
) -> Result<ChatRequestPlan, GatewayError> {
    let secret = account_val
        .get("secret")
        .or_else(|| account_val.get("pluginSecret"))
        .unwrap_or(account_val);
    if secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        return Err(
            GatewayError::with_status(401, "GitHub Copilot 授权已失效，请重新授权")
                .with_code("github_reauthentication_required"),
        );
    }
    let tokens = Tokens::read(account_val)?;
    if tokens.copilot_token.is_empty() {
        return Err(
            GatewayError::with_status(401, "Copilot 会话令牌尚未就绪，请重试或重新授权")
                .with_code("github_reauthentication_required"),
        );
    }
    let model = account::text(body, &["model"]);
    if model.is_empty() {
        return Err(GatewayError::bad_request("Copilot 请求缺少模型"));
    }
    let manual_model = model_rules::is_custom(ID, model);
    let identity = tokens.identity();
    let catalog = models::entry(&identity, model);
    if !manual_model && models::known(&identity) && catalog.is_none() {
        return Err(GatewayError::bad_request(
            "这个 Copilot 账号的模型目录未包含所选模型，请刷新目录或换用有权限的账号",
        )
        .with_code("account_model_unavailable"));
    }

    let endpoint = pick_endpoint(catalog.as_ref());
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let initiator = if is_agent_initiator(messages) {
        "agent"
    } else {
        "user"
    };
    let has_vision = has_vision_content(messages);

    let (url, mut outbound, response_proto) = match endpoint {
        EndpointKind::Chat => {
            let mut clean = strip_internal_fields(body).into_owned();
            if let Some(obj) = clean.as_object_mut() {
                obj.insert("stream".into(), json!(true));
            }
            (
                format!("{}/chat/completions", tokens.api_base),
                clean,
                UpstreamResponse::Chat,
            )
        }
        EndpointKind::Responses => {
            let mut converted =
                responses_request_from_chat(body, model).map_err(GatewayError::bad_request)?;
            if let Some(obj) = converted.as_object_mut() {
                obj.insert("stream".into(), json!(true));
            }
            (
                format!("{}/responses", tokens.api_base),
                strip_internal_fields(&converted).into_owned(),
                UpstreamResponse::Responses,
            )
        }
        EndpointKind::Anthropic => {
            let mut converted =
                anthropic_request_from_chat(body, model).map_err(GatewayError::bad_request)?;
            if let Some(obj) = converted.as_object_mut() {
                obj.insert("stream".into(), json!(true));
            }
            (
                format!("{}/v1/messages", tokens.api_base),
                strip_internal_fields(&converted).into_owned(),
                UpstreamResponse::Anthropic,
            )
        }
    };
    if let Some(obj) = outbound.as_object_mut() {
        obj.retain(|key, _| !key.starts_with("_wb_"));
    }

    let mut headers = http::copilot_headers(&tokens.copilot_token);
    headers.push(("Content-Type".into(), "application/json".into()));
    headers.push(("X-Initiator".into(), initiator.into()));
    if has_vision {
        headers.push(("Copilot-Vision-Request".into(), "true".into()));
    }
    if endpoint == EndpointKind::Anthropic {
        headers.push(("anthropic-version".into(), "2023-06-01".into()));
    }

    let mut plan = ChatRequestPlan::chat(url, headers, outbound);
    plan.response = response_proto;
    plan.policy.respect_model_cooldown = true;
    Ok(plan)
}

pub(super) fn reasoning_patch(level: &str, _model: &str) -> ReasoningPatch {
    let normalized = level.trim().to_ascii_lowercase();
    if model_rules::reasoning_is_off(&normalized) {
        return ReasoningPatch::Skip {
            reason: "关闭思考的绑定保持客户端设置",
        };
    }
    match normalized.as_str() {
        "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => ReasoningPatch::Set {
            field: "reasoning_effort",
            value: json!(normalized),
        },
        _ => ReasoningPatch::Skip {
            reason: "该思考等级未对应到 Copilot 支持的档位",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_account(uid: &str) -> Value {
        json!({
            "secret": {
                "githubToken": "gho_testtoken",
                "accessToken": "tid=session",
                "apiBase": "https://api.individual.githubcopilot.com",
                "githubUserId": uid
            }
        })
    }

    fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn routes_chat_with_initiator_and_vision_headers() {
        let account = sample_account("cp_test_user_1");
        let tokens = Tokens::read(&account).expect("tokens");
        let identity = tokens.identity();
        models::seed_for_test(
            &identity,
            vec![json!({
                "id": "gpt-4.1",
                "supported_endpoints": ["/chat/completions"]
            })],
        );

        let user_body = json!({
            "model": "gpt-4.1",
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "describe" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,abc" } }
                ]
            }]
        });
        let plan = chat(&account, &user_body, &HeaderMap::new()).expect("chat plan");
        assert_eq!(
            plan.url,
            "https://api.individual.githubcopilot.com/chat/completions"
        );
        assert_eq!(plan.response, UpstreamResponse::Chat);
        assert_eq!(header(&plan.headers, "X-Initiator"), Some("user"));
        assert_eq!(header(&plan.headers, "Copilot-Vision-Request"), Some("true"));
        assert_eq!(header(&plan.headers, "Copilot-Integration-Id"), Some("vscode-chat"));

        let agent_body = json!({
            "model": "gpt-4.1",
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "hello" },
                { "role": "user", "content": "next" }
            ]
        });
        let agent_plan = chat(&account, &agent_body, &HeaderMap::new()).expect("agent plan");
        assert_eq!(header(&agent_plan.headers, "X-Initiator"), Some("agent"));
        assert_eq!(header(&agent_plan.headers, "Copilot-Vision-Request"), None);

        models::clear_for_test(&identity);
    }

    #[test]
    fn routes_responses_only_model_to_responses_endpoint() {
        let account = sample_account("cp_test_user_2");
        let tokens = Tokens::read(&account).expect("tokens");
        let identity = tokens.identity();
        models::seed_for_test(
            &identity,
            vec![json!({
                "id": "gpt-5-codex",
                "supported_endpoints": ["/responses"]
            })],
        );
        let body = json!({
            "model": "gpt-5-codex",
            "messages": [{ "role": "user", "content": "fix bug" }]
        });
        let plan = chat(&account, &body, &HeaderMap::new()).expect("responses plan");
        assert_eq!(
            plan.url,
            "https://api.individual.githubcopilot.com/responses"
        );
        assert_eq!(plan.response, UpstreamResponse::Responses);
        assert_eq!(plan.body["stream"], json!(true));
        models::clear_for_test(&identity);
    }
}
