//! Codex 专属 Responses 请求整理，取自 Magpie codex_request.go 与 gateway/codex_backend.go。
//! Chat 转换复用公共层；原生请求不经 Chat，工具、密文思考与原生压缩项原样保留。
//! 未提供 instructions 时使用该模型目录给出的基础指令；不额外冒充客户端或覆盖用户指令。

use axum::http::{HeaderMap, HeaderValue};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::server::core::model_rules;
use crate::server::core::protocol::responses_outbound::responses_request_from_chat;
use crate::server::core::providers::adapter::{ChatRequestPlan, ReasoningPatch, UpstreamResponse};
use crate::server::errors::GatewayError;

use super::{
    account::{self, Tokens},
    http, models,
};

const DROPPED_FIELDS: &[&str] = &[
    "max_output_tokens",
    "max_completion_tokens",
    "max_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "previous_response_id",
    "conversation",
    "prompt",
    "background",
    "user",
    "safety_identifier",
    "prompt_cache_options",
    "prompt_cache_retention",
];

pub(super) fn chat(
    account: &Value,
    body: &Value,
    headers: &HeaderMap,
) -> Result<ChatRequestPlan, GatewayError> {
    let model = account::text(body, &["model"]);
    let mut converted =
        responses_request_from_chat(body, model).map_err(GatewayError::bad_request)?;
    // 公共 Chat 转换器不认识的会话缓存键，在本家的 Responses 发送前保留下来。
    for key in ["prompt_cache_key", "include"] {
        if let Some(value) = body.get(key) {
            converted[key] = value.clone();
        }
    }
    if converted.get("reasoning").is_none() {
        if let Some(reasoning) = body.get("reasoning").filter(|value| value.is_object()) {
            converted["reasoning"] = reasoning.clone();
        }
    }
    build(account, &converted, headers, false)
}

pub fn build_native_request(
    account: &Value,
    body: &Value,
    client_headers: &HeaderMap,
) -> Result<ChatRequestPlan, GatewayError> {
    build(account, body, client_headers, true)
}

pub(super) fn authorized_tokens(account: &Value) -> Result<Tokens, GatewayError> {
    let secret = account
        .get("secret")
        .or_else(|| account.get("pluginSecret"))
        .unwrap_or(account);
    if secret.get("needsRelogin").and_then(Value::as_bool) == Some(true) {
        return Err(
            GatewayError::with_status(401, "Codex 登录授权已失效，请重新授权")
                .with_code("codex_relogin_required"),
        );
    }
    Tokens::read(account)
}

pub(super) fn build_headers(
    tokens: &Tokens,
    client_headers: &HeaderMap,
    accept: &str,
    responses_beta: bool,
    prompt_cache_key: Option<&str>,
) -> Result<Vec<(String, String)>, GatewayError> {
    let mut headers = http::account_headers(&tokens.access, &tokens.account_id);
    headers.extend([
        ("Content-Type".into(), "application/json".into()),
        ("Accept".into(), accept.into()),
        ("version".into(), http::version()),
    ]);
    if responses_beta {
        headers.push(("OpenAI-Beta".into(), "responses=experimental".into()));
    }
    for (key, value) in client_headers {
        let key = key.as_str();
        if !codex_header(key) || matches!(key, "version" | "session_id" | "conversation_id") {
            continue;
        }
        if let Ok(value) = value.to_str() {
            headers.push((key.to_string(), value.to_string()));
        }
    }
    if let Some(key) = prompt_cache_key {
        if key.len() > 512 || HeaderValue::from_str(key).is_err() {
            return Err(GatewayError::bad_request("Codex 会话缓存标识无效"));
        }
        headers.retain(|(name, _)| !matches!(name.as_str(), "session-id" | "thread-id"));
        headers.push(("session-id".into(), key.to_string()));
        headers.push(("thread-id".into(), key.to_string()));
    }
    Ok(headers)
}

fn build(
    account: &Value,
    body: &Value,
    client_headers: &HeaderMap,
    native: bool,
) -> Result<ChatRequestPlan, GatewayError> {
    let model = account::text(body, &["model"]);
    let manual_model = !model.is_empty() && model_rules::is_custom(super::ID, model);
    build_inner(account, body, client_headers, native, manual_model)
}

fn build_inner(
    account: &Value,
    body: &Value,
    client_headers: &HeaderMap,
    native: bool,
    manual_model: bool,
) -> Result<ChatRequestPlan, GatewayError> {
    let tokens = authorized_tokens(account)?;
    let model = account::text(body, &["model"]);
    if model.is_empty() {
        return Err(GatewayError::bad_request("Codex 请求缺少模型"));
    }
    if models::is_image_model(model) {
        return Err(GatewayError::bad_request(format!(
            "{model} 是图片生成模型，请使用 POST /v1/images/generations 或 POST /v1/images/edits"
        )));
    }
    let identity = tokens.identity();
    let catalog = models::entry(&identity, model);
    if !manual_model {
        if !models::known(&identity) {
            return Err(GatewayError::bad_request(
                "尚未取得这个 Codex 账号的模型权限，请先获取模型目录",
            )
            .with_code("account_model_permissions_unknown"));
        }
        if catalog.is_none() {
            return Err(GatewayError::bad_request(
                "这个 Codex 账号的目录未包含所选模型，请换用有权限的账号或刷新目录",
            )
            .with_code("account_model_unavailable"));
        }
    }
    http::observe_client(client_headers);
    let mut body = body
        .as_object()
        .cloned()
        .ok_or_else(|| GatewayError::bad_request("Codex 请求必须是 JSON 对象"))?;
    // store=false 不可能从 response id 找回历史；不可像参考的宽松转换那样静默丢历史。
    for key in ["previous_response_id", "conversation", "prompt"] {
        if body
            .get(key)
            .is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
        {
            return Err(GatewayError::bad_request(format!(
                "Codex 订阅不保存服务端历史，不能使用 {key}，请在 input 中发送完整历史"
            ))
            .with_code("codex_stateless_history_required"));
        }
    }
    if body.get("background").and_then(Value::as_bool) == Some(true) {
        return Err(GatewayError::bad_request(
            "Codex 订阅不支持后台生成，请使用普通或流式请求",
        ));
    }
    for key in DROPPED_FIELDS {
        body.remove(*key);
    }
    body.retain(|key, _| !key.starts_with("_wb_"));
    match body
        .get("service_tier")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("fast") | Some("priority") => {
            body.insert("service_tier".into(), json!("priority"));
        }
        Some("ultrafast") | Some("ultra_fast") | Some("ultra-fast") => {
            body.insert("service_tier".into(), json!("ultrafast"));
        }
        _ => {
            body.remove("service_tier");
        }
    }
    for key in ["tools", "include"] {
        if body.get(key).is_some_and(|value| !value.is_array()) {
            return Err(GatewayError::bad_request(format!("Codex {key} 必须是数组")));
        }
    }
    if body
        .get("parallel_tool_calls")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err(GatewayError::bad_request(
            "Codex parallel_tool_calls 必须是布尔值",
        ));
    }
    if body
        .get("prompt_cache_key")
        .is_some_and(|value| !value.is_string() && !value.is_null())
    {
        return Err(GatewayError::bad_request("Codex 会话缓存标识必须是文本"));
    }
    let input = match body.remove("input") {
        Some(Value::String(text)) => vec![
            json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] }),
        ],
        Some(Value::Array(items)) => items,
        _ => return Err(GatewayError::bad_request("Codex 请求缺少有效的 input 历史")),
    };
    for key in [
        "instructions",
        "tool_choice",
        "parallel_tool_calls",
        "include",
    ] {
        if body.get(key).is_some_and(Value::is_null) {
            body.remove(key);
        }
    }
    if body.get("tool_choice").and_then(Value::as_str) == Some("") {
        body.remove("tool_choice");
    }
    let input = normalize_input(input, native)?;
    if body
        .get("instructions")
        .is_some_and(|value| !value.is_string() && !value.is_null())
    {
        return Err(GatewayError::bad_request("Codex instructions 必须是文本"));
    }
    let instructions = body
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            catalog
                .as_ref()
                .and_then(|catalog| catalog.get("base_instructions"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        });
    if body
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .is_none_or(|key| key.is_empty())
    {
        if let Some(key) = ["session-id", "thread-id", "session_id", "conversation_id"]
            .into_iter()
            .find_map(|key| {
                client_headers
                    .get(key)
                    .and_then(|value| value.to_str().ok())
                    .filter(|value| !value.is_empty())
            })
        {
            body.insert("prompt_cache_key".into(), json!(key));
        }
    }
    if body
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .is_none_or(|key| key.is_empty())
    {
        if let Some(key) = conversation_key(&identity, &instructions, &input) {
            body.insert("prompt_cache_key".into(), json!(key));
        }
    }
    body.insert("instructions".into(), json!(instructions));
    body.insert("input".into(), Value::Array(input));
    body.insert("store".into(), json!(false));
    body.insert("stream".into(), json!(true));
    body.entry("tool_choice".to_string())
        .or_insert_with(|| json!("auto"));
    body.entry("parallel_tool_calls".to_string())
        .or_insert_with(|| json!(true));
    let effort = normalize_reasoning(&mut body, catalog.as_ref())?;
    declare_search(&mut body);
    validate_tool_names(&body)?;
    let headers = build_headers(
        &tokens,
        client_headers,
        "text/event-stream",
        true,
        body.get("prompt_cache_key").and_then(Value::as_str),
    )?;
    let mut plan = ChatRequestPlan::chat(
        format!("{}/responses", http::BASE),
        headers,
        Value::Object(body),
    );
    plan.response = UpstreamResponse::Responses;
    plan.reasoning = Some(effort);
    plan.policy.respect_model_cooldown = true;
    Ok(plan)
}

fn normalize_input(input: Vec<Value>, native: bool) -> Result<Vec<Value>, GatewayError> {
    let mut output = Vec::with_capacity(input.len());
    for mut item in input {
        let Some(fields) = item.as_object_mut() else {
            return Err(GatewayError::bad_request("Codex input 的每一项必须是对象"));
        };
        let kind = fields
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message")
            .to_string();
        if kind == "item_reference" {
            return Err(
                GatewayError::bad_request("Codex 订阅不保存历史引用，请发送完整历史条目")
                    .with_code("codex_stateless_history_required"),
            );
        }
        if kind == "reasoning" && !native {
            // 跨协议的明文思考不是 Codex 的可重放密文，不能造一个 rs_* 让上游找。
            if fields
                .get("encrypted_content")
                .and_then(Value::as_str)
                .is_none_or(|value| value.is_empty())
            {
                continue;
            }
            fields.remove("content");
        }
        let notification = matches!(
            kind.as_str(),
            "function_call_output" | "custom_tool_call_output"
        ) && fields
            .get("call_id")
            .and_then(Value::as_str)
            .is_none_or(|value| value.is_empty());
        if !notification {
            fields.remove("id");
            if matches!(kind.as_str(), "message" | "reasoning") {
                fields.remove("status");
            }
        }
        if matches!(
            kind.as_str(),
            "function_call"
                | "function_call_output"
                | "local_shell_call"
                | "local_shell_call_output"
                | "custom_tool_call"
                | "custom_tool_call_output"
                | "tool_search_call"
                | "tool_search_output"
        ) {
            if let Some(id) = fields
                .get("call_id")
                .and_then(Value::as_str)
                .filter(|id| id.len() > 64)
            {
                fields.insert(
                    "call_id".into(),
                    json!(format!("{:x}", Sha256::digest(id.trim().as_bytes()))),
                );
            }
        }
        if kind == "message" && fields.get("role").and_then(Value::as_str) == Some("system") {
            fields.insert("role".into(), json!("developer"));
        }
        // 不丢失 orphan 工具结果，也不转成捏造的 assistant 文本；原生历史交给上游判定。
        fields.retain(|key, _| !key.starts_with("_wb_"));
        output.push(item);
    }
    Ok(output)
}

fn normalize_reasoning(
    body: &mut Map<String, Value>,
    catalog: Option<&Value>,
) -> Result<Option<String>, GatewayError> {
    let mut effort = None;
    if let Some(reasoning) = body.get_mut("reasoning").filter(|value| !value.is_null()) {
        let fields = reasoning
            .as_object_mut()
            .ok_or_else(|| GatewayError::bad_request("Codex reasoning 必须是对象"))?;
        if let Some(value) = fields.get("effort").and_then(Value::as_str) {
            // Codex 客户端选择 Persistent 时底层实际发送 reasoning.effort="disabled"
            //（上游目录列出的是 "persistent" 而非 "disabled"，且上游不接受 wire 值 "persistent"），
            // 因此将 "persistent" 归一为 "disabled"，并在本地目录校验中将两者视为等价：
            // 目录支持 "persistent"/"disabled" 的账号放行并发送 "disabled"，
            // 明确不支持的低配账号仍在本地拒绝以保留混合账号池自动切号能力。
            let normalized = value.trim().to_ascii_lowercase();
            let value = match normalized.as_str() {
                "ultra" => "max".to_string(),
                "persistent" => "disabled".to_string(),
                _ => normalized,
            };
            if let Some(levels) = catalog
                .and_then(|catalog| catalog.get("supported_reasoning_levels"))
                .and_then(Value::as_array)
            {
                if !levels.is_empty()
                    && !levels.iter().any(|entry| {
                        let catalog_effort = account::text(entry, &["effort"])
                            .trim()
                            .to_ascii_lowercase();
                        catalog_effort == value
                            || (value == "disabled" && catalog_effort == "persistent")
                    })
                {
                    return Err(GatewayError::bad_request(
                        "这个 Codex 账号不支持所选思考等级，请换用相应套餐或调整等级",
                    )
                    .with_code("account_model_unavailable"));
                }
            }
            fields.insert("effort".into(), json!(value));
            effort = Some(value);
        }
        if effort.as_deref() != Some("none") {
            fields
                .entry("summary".to_string())
                .or_insert_with(|| json!("auto"));
        }
    }
    if effort.as_deref() != Some("none") {
        let include = body
            .entry("include".to_string())
            .or_insert_with(|| json!([]));
        let include = include
            .as_array_mut()
            .ok_or_else(|| GatewayError::bad_request("Codex include 必须是数组"))?;
        if !include
            .iter()
            .any(|value| value.as_str() == Some("reasoning.encrypted_content"))
        {
            include.push(json!("reasoning.encrypted_content"));
        }
    }
    if !body.contains_key("text")
        && catalog
            .and_then(|catalog| catalog.get("support_verbosity"))
            .and_then(Value::as_bool)
            == Some(true)
    {
        let verbosity = catalog
            .and_then(|catalog| catalog.get("default_verbosity"))
            .and_then(Value::as_str)
            .unwrap_or("medium");
        body.insert("text".into(), json!({ "verbosity": verbosity }));
    }
    Ok(effort)
}

fn conversation_key(identity: &str, instructions: &str, input: &[Value]) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(identity.as_bytes());
    hash.update([0]);
    hash.update(instructions.as_bytes());
    for item in input {
        hash.update(serde_json::to_vec(item).ok()?);
        if account::text(item, &["role"]) == "user" {
            let hex = format!("{:x}", hash.finalize());
            return Some(format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..32]
            ));
        }
    }
    None
}

fn codex_header(key: &str) -> bool {
    if key.contains("authorization")
        || matches!(
            key,
            "x-oai-attestation" | "x-openai-codex-luna-reserve" | "x-codex-turn-state"
        )
    {
        return false;
    }
    matches!(key, "session-id" | "thread-id" | "x-client-request-id")
        || key.starts_with("x-openai-")
        || key.starts_with("x-codex-")
}

fn declares_search(tools: &[Value]) -> bool {
    tools.iter().any(|tool| {
        let kind = account::text(tool, &["type"]);
        kind.starts_with("web_search")
            || kind == "function" && account::text(tool, &["name"]) == "web.run"
            || kind == "namespace"
                && account::text(tool, &["name"]) == "web"
                && tool
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(|tools| {
                        tools
                            .iter()
                            .any(|tool| account::text(tool, &["name"]) == "run")
                    })
    })
}

fn declare_search(body: &mut Map<String, Value>) {
    let Some(input) = body.get("input").and_then(Value::as_array) else {
        return;
    };
    if !input
        .iter()
        .any(|item| account::text(item, &["type"]) == "web_search_call")
    {
        return;
    }
    let additional = input
        .iter()
        .position(|item| account::text(item, &["type"]) == "additional_tools");
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if declares_search(&tools)
        || input.iter().any(|item| {
            account::text(item, &["type"]) == "additional_tools"
                && item
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(|tools| declares_search(tools))
        })
    {
        return;
    }
    let offered = !tools.is_empty()
        || input.iter().any(|item| {
            account::text(item, &["type"]) == "additional_tools"
                && item
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(|tools| !tools.is_empty())
        });
    let lite = body
        .get("reasoning")
        .and_then(|item| item.get("context"))
        .and_then(Value::as_str)
        == Some("all_turns");
    let search = json!({ "type": "web_search", "external_web_access": false });
    if let Some(index) = additional {
        if let Some(item) = body
            .get_mut("input")
            .and_then(Value::as_array_mut)
            .and_then(|items| items.get_mut(index))
        {
            let mut tools = item
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            tools.push(search);
            item["tools"] = Value::Array(tools);
        }
    } else if lite {
        if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
            input.insert(
                0,
                json!({ "type": "additional_tools", "role": "developer", "tools": [search] }),
            );
        }
    } else {
        let mut tools = tools;
        tools.push(search);
        body.insert("tools".into(), Value::Array(tools));
    }
    if !offered
        && body
            .get("tool_choice")
            .and_then(Value::as_str)
            .is_none_or(|choice| matches!(choice, "" | "auto" | "none"))
    {
        body.insert("tool_choice".into(), json!("none"));
    }
}

fn validate_tool_names(body: &Map<String, Value>) -> Result<(), GatewayError> {
    // Magpie 还原工具名需要回程映射；当前共用计划无此元数据，不能只改出站让工具失配。
    // 因此无效名字明确拒绝，合法工具名/namespace 与原生工具载荷不改。
    fn check(value: &Value, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        if let Some(values) = value.as_array() {
            return values.iter().all(|value| check(value, depth + 1));
        }
        let kind = account::text(value, &["type"]);
        if matches!(
            kind,
            "function" | "custom" | "function_call" | "custom_tool_call"
        ) {
            let name = account::text(value, &["name"]);
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.' | b'-'))
            {
                return false;
            }
        }
        value
            .get("tools")
            .is_none_or(|tools| check(tools, depth + 1))
    }
    for key in ["tools", "input", "tool_choice"] {
        if body.get(key).is_some_and(|value| !check(value, 0)) {
            return Err(GatewayError::bad_request(
                "Codex 工具名称只能包含英文字母、数字、下划线、点和连字符；未改名以免工具结果失配",
            ));
        }
    }
    Ok(())
}

pub(super) fn reasoning_patch(level: &str, model: &str) -> ReasoningPatch {
    let normalized = level.trim().to_ascii_lowercase();
    if crate::server::core::model_rules::reasoning_is_off(&normalized) {
        return ReasoningPatch::Skip {
            reason: "关闭思考的绑定保持客户端设置",
        };
    }
    let level = match normalized.as_str() {
        "ultra" => "max".to_string(),
        "persistent" => "disabled".to_string(),
        _ => normalized,
    };
    let listed = models::list().iter().any(|entry| {
        account::text(entry, &["id"]) == model
            && entry
                .get("reasoningLevels")
                .and_then(Value::as_array)
                .is_some_and(|levels| {
                    levels.iter().any(|item| {
                        item.as_str().is_some_and(|candidate| {
                            let candidate = candidate.trim().to_ascii_lowercase();
                            candidate == level
                                || (level == "disabled" && candidate == "persistent")
                        })
                    })
                })
    });
    if listed {
        ReasoningPatch::Set {
            field: "reasoning_effort",
            value: json!(level),
        }
    } else {
        ReasoningPatch::Skip {
            reason: "Codex 账号目录尚未声明这个思考等级",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::protocol::anthropic::chat_from_anthropic;

    fn sample_account(account_id: &str) -> Value {
        json!({
            "secret": {
                "authMode": "chatgpt",
                "accessToken": "eyJhbGciOiJub25lIn0.e30.sig",
                "accountId": account_id,
            }
        })
    }

    fn seed_test_model(account: &Value, slug: &str) -> String {
        let identity = authorized_tokens(account)
            .expect("测试凭据应可解析")
            .identity();
        models::seed_for_test(
            &identity,
            vec![json!({
                "slug": slug,
                "display_name": slug,
                "visibility": "list",
                "base_instructions": "base codex instructions",
                "supported_reasoning_levels": [
                    { "effort": "low" },
                    { "effort": "medium" },
                    { "effort": "high" }
                ],
                "default_reasoning_level": "medium",
                "support_verbosity": true,
                "default_verbosity": "medium"
            })],
        );
        identity
    }

    #[test]
    fn anthropic_to_codex_strips_metadata_and_unsupported_fields() {
        let account = sample_account("acct_codex_issue_777_anthropic");
        let identity = seed_test_model(&account, "gpt-5.6-luna");

        let anthropic_body = json!({
            "model": "gpt-5.6-luna",
            "max_tokens": 16384,
            "temperature": 0.3,
            "top_p": 0.9,
            "stream": true,
            "system": [{ "type": "text", "text": "You are Claude Code." }],
            "metadata": {
                "user_id": "user_abc_account__session_xyz"
            },
            "thinking": {
                "type": "enabled",
                "budget_tokens": 10000
            },
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "hi" }] }
            ]
        });

        let chat_body = chat_from_anthropic(&anthropic_body).expect("Anthropic 转 Chat 应成功");
        assert!(
            chat_body.get("metadata").is_some(),
            "公共 Anthropic 转换层应保留 metadata 供标准上游和粘性选路使用"
        );

        let plan = chat(&account, &chat_body, &HeaderMap::new())
            .expect("Codex 订阅跨协议请求计划应构造成功");
        models::clear_for_test(&identity);

        assert_eq!(plan.url, "https://chatgpt.com/backend-api/codex/responses");
        assert_eq!(plan.body["model"], json!("gpt-5.6-luna"));
        assert_eq!(plan.body["store"], json!(false));
        assert_eq!(plan.body["stream"], json!(true));
        assert_eq!(plan.body["instructions"], json!("You are Claude Code."));
        assert_eq!(plan.body["reasoning"]["effort"], json!("high"));
        for forbidden in [
            "metadata",
            "max_output_tokens",
            "max_tokens",
            "temperature",
            "top_p",
        ] {
            assert!(
                plan.body.get(forbidden).is_none(),
                "Codex 上游请求体不应包含 {forbidden}"
            );
        }
    }

    #[test]
    fn native_codex_request_strips_unsupported_fields_and_keeps_codex_fields() {
        let account = sample_account("acct_codex_issue_777_native");
        let identity = seed_test_model(&account, "gpt-5.6-luna");

        let native_body = json!({
            "model": "gpt-5.6-luna",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "metadata": { "user_id": "u-1" },
            "prompt_cache_retention": "24h",
            "prompt_cache_options": { "mode": "explicit" },
            "truncation": "auto",
            "max_tool_calls": 4,
            "top_logprobs": 2,
            "moderation": "auto",
            "user": "client-user",
            "safety_identifier": "safe-1",
            "service_tier": "priority",
            "client_metadata": { "x-codex-turn-metadata": "{\"session_id\":\"s-1\"}" },
            "stream_options": { "reasoning_summary_delivery": "auto" }
        });

        let plan = build_native_request(&account, &native_body, &HeaderMap::new())
            .expect("Codex 订阅原生请求计划应构造成功");
        models::clear_for_test(&identity);

        for forbidden in [
            "metadata",
            "prompt_cache_retention",
            "prompt_cache_options",
            "truncation",
            "max_tool_calls",
            "top_logprobs",
            "moderation",
            "user",
            "safety_identifier",
        ] {
            assert!(
                plan.body.get(forbidden).is_none(),
                "Codex 原生请求体不应包含 {forbidden}"
            );
        }
        assert_eq!(plan.body["service_tier"], json!("priority"));
        assert_eq!(
            plan.body["client_metadata"]["x-codex-turn-metadata"],
            json!("{\"session_id\":\"s-1\"}")
        );
        assert_eq!(
            plan.body["stream_options"]["reasoning_summary_delivery"],
            json!("auto")
        );
    }

    #[test]
    fn manual_model_falls_back_when_absent_from_account_catalog() {
        let account = sample_account("acct_codex_issue_858_manual");
        let identity = seed_test_model(&account, "gpt-5.6-luna");
        let body = json!({
            "model": "gpt-6.3-astra",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "high" }
        });

        let rejected = build_inner(&account, &body, &HeaderMap::new(), true, false)
            .err()
            .expect("非手动模型不在目录中时应保持原有拒绝逻辑");
        assert_eq!(rejected.code.as_deref(), Some("account_model_unavailable"));

        let plan = build_inner(&account, &body, &HeaderMap::new(), true, true)
            .expect("手动模型不在上游目录中时应允许透传回退");
        models::clear_for_test(&identity);

        assert_eq!(plan.url, "https://chatgpt.com/backend-api/codex/responses");
        assert_eq!(plan.body["model"], json!("gpt-6.3-astra"));
        assert_eq!(plan.body["store"], json!(false));
        assert_eq!(plan.body["stream"], json!(true));
        assert_eq!(plan.body["instructions"], json!(""));
        assert_eq!(plan.body["reasoning"]["effort"], json!("high"));

        let unknown_account = sample_account("acct_codex_issue_858_unknown_catalog");
        let unknown_rejected =
            build_inner(&unknown_account, &body, &HeaderMap::new(), true, false)
                .err()
                .expect("账号未拉取目录时非手动模型应返回权限未知错误");
        assert_eq!(
            unknown_rejected.code.as_deref(),
            Some("account_model_permissions_unknown")
        );

        let unknown_plan = build_inner(&unknown_account, &body, &HeaderMap::new(), true, true)
            .expect("账号未拉取目录时手动模型也应允许直接透传");
        assert_eq!(unknown_plan.body["model"], json!("gpt-6.3-astra"));
    }

    #[test]
    fn persistent_and_disabled_reasoning_passthrough_without_local_rejection() {
        let account = sample_account("acct_codex_issue_1068_persistent");
        let identity = authorized_tokens(&account)
            .expect("测试凭据应可解析")
            .identity();
        models::seed_for_test(
            &identity,
            vec![json!({
                "slug": "gpt-6.3-astra",
                "display_name": "gpt-6.3-astra",
                "visibility": "list",
                "base_instructions": "base codex instructions",
                "supported_reasoning_levels": [
                    { "effort": "low" },
                    { "effort": "medium" },
                    { "effort": "high" },
                    { "effort": "xhigh" },
                    { "effort": "max" },
                    { "effort": "ultra" },
                    { "effort": "persistent" }
                ],
                "default_reasoning_level": "medium",
                "support_verbosity": true,
                "default_verbosity": "medium"
            })],
        );

        let disabled_body = json!({
            "model": "gpt-6.3-astra",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "disabled", "summary": "detailed" },
            "service_tier": "priority"
        });
        let disabled_plan = build_native_request(&account, &disabled_body, &HeaderMap::new())
            .expect("Codex Persistent 实际发送的 disabled 应直接透传");
        assert_eq!(disabled_plan.body["reasoning"]["effort"], json!("disabled"));
        assert_eq!(disabled_plan.body["reasoning"]["summary"], json!("detailed"));
        assert_eq!(disabled_plan.reasoning, Some(Some("disabled".to_string())));

        let persistent_body = json!({
            "model": "gpt-6.3-astra",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "persistent" }
        });
        let persistent_plan = build_native_request(&account, &persistent_body, &HeaderMap::new())
            .expect("persistent 档位应归一为 disabled 透传给上游");
        assert_eq!(persistent_plan.body["reasoning"]["effort"], json!("disabled"));
        assert_eq!(persistent_plan.body["reasoning"]["summary"], json!("auto"));
        assert_eq!(persistent_plan.reasoning, Some(Some("disabled".to_string())));

        let ultra_body = json!({
            "model": "gpt-6.3-astra",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "ultra" }
        });
        let ultra_plan = build_native_request(&account, &ultra_body, &HeaderMap::new())
            .expect("ultra 档位应继续映射为 max");
        assert_eq!(ultra_plan.body["reasoning"]["effort"], json!("max"));

        models::clear_for_test(&identity);

        // 账号目录只有 low/medium/high（无 persistent/disabled）时，必须在本地拒绝以保留混合账号池自动切号
        let limited_account = sample_account("acct_codex_issue_1068_limited");
        let limited_identity = seed_test_model(&limited_account, "gpt-5.6-luna");
        let limited_disabled = json!({
            "model": "gpt-5.6-luna",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "disabled" }
        });
        let rejected_disabled = build_native_request(&limited_account, &limited_disabled, &HeaderMap::new())
            .err()
            .expect("不含 persistent/disabled 的账号应在本地拒绝以允许自动切号");
        assert_eq!(rejected_disabled.code.as_deref(), Some("account_model_unavailable"));

        let unsupported_body = json!({
            "model": "gpt-5.6-luna",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "xhigh" }
        });
        let rejected = build_native_request(&limited_account, &unsupported_body, &HeaderMap::new())
            .err()
            .expect("其它不在目录中的思考等级仍应被本地拦截");
        assert_eq!(rejected.code.as_deref(), Some("account_model_unavailable"));
        models::clear_for_test(&limited_identity);

        // 目录未声明 supported_reasoning_levels 的模型不应拦截 disabled，继续透传上游判定
        let manual_account = sample_account("acct_codex_issue_1068_manual");
        let manual_identity = authorized_tokens(&manual_account)
            .expect("测试凭据应可解析")
            .identity();
        models::seed_for_test(
            &manual_identity,
            vec![json!({
                "slug": "gpt-custom-unlisted",
                "display_name": "gpt-custom-unlisted",
                "visibility": "list",
                "base_instructions": "base codex instructions"
            })],
        );
        let manual_disabled = json!({
            "model": "gpt-custom-unlisted",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "disabled" }
        });
        let manual_plan = build_native_request(&manual_account, &manual_disabled, &HeaderMap::new())
            .expect("未声明思考等级白名单的模型应继续透传 disabled");
        assert_eq!(manual_plan.body["reasoning"]["effort"], json!("disabled"));
        models::clear_for_test(&manual_identity);
    }

    #[test]
    fn reasoning_effort_case_insensitive_normalization() {
        let account = sample_account("acct_codex_issue_1099_case");
        let identity = authorized_tokens(&account)
            .expect("测试凭据应可解析")
            .identity();
        models::seed_for_test(
            &identity,
            vec![json!({
                "slug": "gpt-6.3-astra",
                "display_name": "gpt-6.3-astra",
                "visibility": "list",
                "base_instructions": "base codex instructions",
                "supported_reasoning_levels": [
                    { "effort": "low" },
                    { "effort": "medium" },
                    { "effort": "high" },
                    { "effort": "xhigh" },
                    { "effort": "max" },
                    { "effort": "ultra" },
                    { "effort": "persistent" }
                ],
                "default_reasoning_level": "medium",
                "support_verbosity": true,
                "default_verbosity": "medium"
            })],
        );

        for (input, expected) in [
            ("Max", "max"),
            ("MAX", "max"),
            (" High ", "high"),
            ("ULTRA", "max"),
            ("Persistent", "disabled"),
            ("DISABLED", "disabled"),
        ] {
            let body = json!({
                "model": "gpt-6.3-astra",
                "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
                "reasoning": { "effort": input }
            });
            let plan = build_native_request(&account, &body, &HeaderMap::new())
                .expect("大小写变体应归一为规范小写并通过校验");
            assert_eq!(plan.body["reasoning"]["effort"], json!(expected), "input={input}");
            assert_eq!(plan.reasoning, Some(Some(expected.to_string())), "input={input}");
        }
        models::clear_for_test(&identity);

        let limited_account = sample_account("acct_codex_issue_1099_limited");
        let limited_identity = seed_test_model(&limited_account, "gpt-5.6-luna");
        let unsupported_body = json!({
            "model": "gpt-5.6-luna",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] }],
            "reasoning": { "effort": "XHIGH" }
        });
        let rejected = build_native_request(&limited_account, &unsupported_body, &HeaderMap::new())
            .err()
            .expect("账号不支持的大写档位仍应被本地拦截");
        assert_eq!(rejected.code.as_deref(), Some("account_model_unavailable"));
        models::clear_for_test(&limited_identity);
    }
}
