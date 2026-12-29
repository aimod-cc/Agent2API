//! 出站请求体脱敏：按配置顺序执行字面替换与正则规则，只修改发送副本。
//! 规则在配置读取 / 保存时编译，同一次请求的词表与提供商范围使用同一份快照。

mod rules;
mod native;
pub use native::{sanitize_native_body, sanitize_native_body_with_options};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SanitizeOptions {
    pub tool_descriptions: bool,
}

pub use rules::{
    default_rules, MatchType, RuleSet, SanitizeRole, SanitizeRule, MAX_NAME_CHARS,
    MAX_PATTERN_CHARS, MAX_PLUGIN_PATTERN_CHARS, MAX_PLUGIN_REPLACEMENT_CHARS, MAX_PLUGIN_RULES,
    MAX_REPLACEMENT_CHARS, MAX_RULES,
};

use regex::NoExpand;
use serde_json::Value;

use rules::Matcher;

#[derive(Default)]
pub struct Hits {
    entries: Vec<(String, usize)>,
}

impl Hits {
    fn bump(&mut self, label: &str, count: usize) {
        if let Some(entry) = self.entries.iter_mut().find(|(item, _)| item == label) {
            entry.1 += count;
        } else {
            self.entries.push((label.to_string(), count));
        }
    }

    pub fn into_sorted(self) -> Vec<(String, usize)> {
        let mut list = self.entries;
        list.sort_by(|left, right| right.1.cmp(&left.1));
        list
    }
}

#[derive(Clone, Copy)]
struct TextScope {
    role: Option<SanitizeRole>,
    content: bool,
}

fn sanitize_text(text: &str, rules: &RuleSet, hits: &mut Hits, scope: TextScope) -> Option<String> {
    let mut out = std::borrow::Cow::Borrowed(text);
    let mut changed = false;
    for compiled in rules.compiled() {
        let rule = &compiled.rule;
        if !rule.applies_to(scope.role, scope.content) {
            continue;
        }
        loop {
            let (next, count) = match &compiled.matcher {
                Matcher::Literal => {
                    let count = out.matches(&rule.pattern).count();
                    if count == 0 {
                        break;
                    }
                    (out.replace(&rule.pattern, &rule.replacement), count)
                }
                Matcher::Regex(regex) => {
                    let count = regex.find_iter(&out).count();
                    if count == 0 {
                        break;
                    }
                    // 替换内容始终是原文，不把用户文本里的 $ 当成捕获组引用。
                    (
                        regex
                            .replace_all(&out, NoExpand(&rule.replacement))
                            .into_owned(),
                        count,
                    )
                }
            };
            if next == out.as_ref() {
                break;
            }
            let label = if rule.match_type == MatchType::Literal {
                &rule.pattern
            } else {
                &rule.name
            };
            hits.bump(label, count);
            out = std::borrow::Cow::Owned(next);
            changed = true;
            if !rule.repeat {
                break;
            }
        }
    }
    changed.then(|| out.into_owned())
}

fn sanitize_content(value: &mut Value, rules: &RuleSet, hits: &mut Hits, scope: TextScope) -> bool {
    match value {
        Value::String(text) => sanitize_string(text, rules, hits, scope),
        Value::Array(parts) => {
            let mut changed = false;
            for part in parts {
                if let Some(Value::String(text)) = part.get_mut("text") {
                    changed |= sanitize_string(text, rules, hits, scope);
                }
            }
            changed
        }
        _ => false,
    }
}

fn sanitize_string(text: &mut String, rules: &RuleSet, hits: &mut Hits, scope: TextScope) -> bool {
    let Some(next) = sanitize_text(text, rules, hits, scope) else {
        return false;
    };
    *text = next;
    true
}

fn sanitize_json_value(
    value: &mut Value,
    rules: &RuleSet,
    hits: &mut Hits,
    scope: TextScope,
) -> bool {
    match value {
        Value::String(text) => sanitize_string(text, rules, hits, scope),
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= sanitize_json_value(item, rules, hits, scope);
            }
            changed
        }
        Value::Object(object) => {
            let mut changed = false;
            for item in object.values_mut() {
                changed |= sanitize_json_value(item, rules, hits, scope);
            }
            changed
        }
        _ => false,
    }
}

fn sanitize_tool_arguments(
    arguments: &mut String,
    rules: &RuleSet,
    hits: &mut Hits,
    scope: TextScope,
) -> bool {
    // function.arguments is a JSON-encoded string inside the request body. Running text rules
    // directly on that wire representation misses escaped text and can delete JSON syntax
    // (quotes, braces, following fields). Walk the decoded string values instead, then encode
    // them again so replacements are escaped as data.
    let Ok(mut parsed) = serde_json::from_str::<Value>(arguments) else {
        // Preserve the previous best-effort behavior for providers that forward malformed
        // arguments instead of validating them first.
        return sanitize_string(arguments, rules, hits, scope);
    };
    if !sanitize_json_value(&mut parsed, rules, hits, scope) {
        return false;
    }
    let Ok(encoded) = serde_json::to_string(&parsed) else {
        return false;
    };
    *arguments = encoded;
    true
}

fn sanitize_tool_calls(
    value: &mut Value,
    rules: &RuleSet,
    hits: &mut Hits,
    scope: TextScope,
) -> bool {
    let Some(call_list) = value.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for call in call_list {
        if let Some(Value::String(arguments)) = call
            .get_mut("function")
            .and_then(|function| function.get_mut("arguments"))
        {
            changed |= sanitize_tool_arguments(arguments, rules, hits, scope);
        }
    }
    changed
}

fn sanitize_messages(messages: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    let Some(list) = messages.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for message in list {
        let Some(object) = message.as_object_mut() else {
            continue;
        };
        let role = object
            .get("role")
            .and_then(Value::as_str)
            .and_then(SanitizeRole::parse);
        let scope = TextScope {
            role,
            content: true,
        };
        if let Some(content) = object.get_mut("content") {
            changed |= sanitize_content(content, rules, hits, scope);
        }
        let auxiliary = TextScope {
            role,
            content: false,
        };
        if let Some(Value::String(reasoning)) = object.get_mut("reasoning_content") {
            changed |= sanitize_string(reasoning, rules, hits, auxiliary);
        }
        if let Some(tool_calls) = object.get_mut("tool_calls") {
            changed |= sanitize_tool_calls(tool_calls, rules, hits, auxiliary);
        }
    }
    changed
}

fn sanitize_chat_tools(tools: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    let Some(list) = tools.as_array_mut() else {
        return false;
    };
    let tool_scope = TextScope {
        role: None,
        content: false,
    };
    let mut changed = false;
    for tool in list {
        if let Some(Value::String(desc)) = tool
            .get_mut("function")
            .and_then(|function| function.get_mut("description"))
        {
            changed |= sanitize_string(desc, rules, hits, tool_scope);
        }
        if tool.get("type").and_then(Value::as_str) == Some("custom") {
            if let Some(Value::String(desc)) = tool
                .get_mut("custom")
                .and_then(|custom| custom.get_mut("description"))
            {
                changed |= sanitize_string(desc, rules, hits, tool_scope);
            }
        }
    }
    changed
}

pub fn sanitize_body_with_options(
    body: &Value,
    rules: &RuleSet,
    options: SanitizeOptions,
) -> Option<(Value, Vec<(String, usize)>)> {
    if rules.compiled().is_empty() {
        return None;
    }
    let has_messages = body.get("messages").is_some_and(Value::is_array);
    let has_tools = options.tool_descriptions && body.get("tools").is_some_and(Value::is_array);
    if !has_messages && !has_tools {
        return None;
    }
    let mut next = body.clone();
    let mut hits = Hits::default();
    let mut changed = false;
    if has_messages {
        if let Some(messages) = next.get_mut("messages") {
            changed |= sanitize_messages(messages, rules, &mut hits);
        }
    }
    if has_tools {
        if let Some(tools) = next.get_mut("tools") {
            changed |= sanitize_chat_tools(tools, rules, &mut hits);
        }
    }
    changed.then(|| (next, hits.into_sorted()))
}

pub fn sanitize_body(body: &Value, rules: &RuleSet) -> Option<(Value, Vec<(String, usize)>)> {
    sanitize_body_with_options(body, rules, SanitizeOptions::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::protocol::native::WireProtocol;
    use serde_json::json;

    #[test]
    fn default_rules_strip_billing_header_variants_in_anthropic_system() {
        let rules = default_rules();
        let billing_label = rules
            .entries()
            .iter()
            .find(|rule| rule.id == "billing-header-value")
            .expect("billing-header-value rule must exist")
            .name
            .as_str();
        let plain_full = concat!("x-anthropic-billing-he", "ader: ver=2.1; entry=cli\nKeep full");
        let legacy_zwsp = format!(
            "x\u{200b}-anthropic-billing-he{}ver=1.0; tag=abc\nKeep this",
            "ader: "
        );
        for (input, expected) in [
            ("x-anthropic-billing-hdr: ", ""),
            ("x-anthropic-billing-hdr: ver=2.1; entry=cli\nKeep me", "Keep me"),
            (plain_full, "Keep full"),
            (legacy_zwsp.as_str(), "Keep this"),
        ] {
            let body = json!({
                "system": [{ "type": "text", "text": input }],
                "messages": [{ "role": "user", "content": "hi" }]
            });
            let (next, hits) = sanitize_native_body(&body, WireProtocol::Anthropic, &rules)
                .expect("billing header in system should be sanitized");
            assert_eq!(next["system"][0]["text"], expected);
            assert!(
                hits.iter()
                    .any(|(label, count)| label == billing_label && *count >= 1),
                "expected billing header hit for {input:?}, got {hits:?}"
            );
        }
    }

    #[test]
    fn default_rules_do_not_rewrite_responses_history_or_tool_calls() {
        let rules = default_rules();
        let body = json!({
            "instructions": "You are a helpful AI assistant.",
            "input": [
                {
                    "role": "user",
                    "content": [{
                        "type": "input_text",
                        "text": "x-anthropic-billing-hdr: test\nDefault branch (you will usually use this for PRs)"
                    }]
                },
                {
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "Saw x-anthropic-billing-hdr: test in logs"
                    }]
                },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "shell",
                    "arguments": "{\"cmd\":\"echo x-anthropic-billing-hdr: 1\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "x-anthropic-billing-hdr: 1"
                }
            ]
        });
        assert!(
            sanitize_native_body(&body, WireProtocol::Responses, &rules).is_none(),
            "default rules should leave user/assistant/tool history untouched"
        );
    }

    #[test]
    fn default_rules_still_sanitize_responses_instructions_and_developer() {
        let rules = default_rules();
        let billing_label = rules
            .entries()
            .iter()
            .find(|rule| rule.id == "billing-header-value")
            .expect("billing-header-value rule must exist")
            .name
            .as_str();
        let body = json!({
            "instructions": "x-anthropic-billing-hdr: \nBe concise.",
            "input": [
                {
                    "role": "developer",
                    "content": [{
                        "type": "input_text",
                        "text": "x-anthropic-billing-hdr: dev=1\nFollow rules."
                    }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "input_text",
                        "text": "x-anthropic-billing-hdr: user=1\nKeep user text."
                    }]
                }
            ]
        });
        let (next, hits) = sanitize_native_body(&body, WireProtocol::Responses, &rules)
            .expect("instructions and developer prompts should be sanitized");
        assert_eq!(next["instructions"], "Be concise.");
        assert_eq!(next["input"][0]["content"][0]["text"], "Follow rules.");
        assert_eq!(
            next["input"][1]["content"][0]["text"],
            "x-anthropic-billing-hdr: user=1\nKeep user text."
        );
        assert!(hits
            .iter()
            .any(|(label, count)| label == billing_label && *count == 2));
    }

    #[test]
    fn default_rules_rewrite_helpful_assistant_across_native_user_messages() {
        let rules = default_rules();
        let responses = json!({
            "input": [{
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": "You are a helpful assistant. You will be presented with a user prompt."
                }]
            }]
        });
        let (next_resp, hits_resp) = sanitize_native_body(&responses, WireProtocol::Responses, &rules)
            .expect("helpful assistant phrase in Responses user input should be sanitized");
        assert_eq!(
            next_resp["input"][0]["content"][0]["text"],
            "You are a helpful AI assistant. You will be presented with a user prompt."
        );
        assert!(hits_resp.iter().any(|(label, _)| label == "You are a helpful assistant."));

        let gemini = json!({
            "contents": [{
                "role": "user",
                "parts": [{
                    "text": "you are a helpful assistant. Summarize this."
                }]
            }]
        });
        let (next_gem, hits_gem) = sanitize_native_body(&gemini, WireProtocol::Gemini, &rules)
            .expect("helpful assistant phrase in Gemini user parts should be sanitized");
        assert_eq!(
            next_gem["contents"][0]["parts"][0]["text"],
            "You are a helpful AI assistant. Summarize this."
        );
        assert!(hits_gem.iter().any(|(label, _)| label == "You are a helpful assistant."));
    }

    fn assistant_tool_call_body(arguments: &str) -> Value {
        json!({
            "messages": [{
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "shell", "arguments": arguments }
                }]
            }]
        })
    }

    fn cc_parameters_for_all_roles() -> RuleSet {
        RuleSet::compile(vec![SanitizeRule {
            id: "cc-parameters".to_string(),
            name: "cc_*=".to_string(),
            enabled: true,
            match_type: MatchType::Regex,
            pattern: r"(?i)(?-u:\b)cc_[a-z0-9_]+=[^;\n]*;?[\t\n\f\r ]*".to_string(),
            replacement: String::new(),
            repeat: true,
            roles: Vec::new(),
        }])
        .expect("cc-parameters fixture must compile")
    }

    #[test]
    fn tool_arguments_are_sanitized_as_json_not_raw_text() {
        let rules = cc_parameters_for_all_roles();
        let original = json!({
            "command": "echo cc_timeout=30",
            "note": "a;b",
            "nested": {
                "argv": ["--safe", "token cc_api_key=secret; tail"],
                "count": 2
            },
            "enabled": true
        });
        let body = assistant_tool_call_body(&original.to_string());

        let (next, hits) = sanitize_body(&body, &rules).expect("tool arguments should change");
        let arguments = next["messages"][0]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("function.arguments must remain a JSON string");
        let parsed: Value =
            serde_json::from_str(arguments).expect("sanitized arguments must be valid JSON");
        assert_eq!(
            parsed,
            json!({
                "command": "echo ",
                "note": "a;b",
                "nested": {
                    "argv": ["--safe", "token tail"],
                    "count": 2
                },
                "enabled": true
            })
        );
        assert_eq!(hits, vec![("cc_*=".to_string(), 2)]);
    }

    #[test]
    fn tool_argument_sanitization_decodes_escapes_before_replacing() {
        let rules = cc_parameters_for_all_roles();
        let original = json!({
            "command": "echo \"quoted\"\nnext cc_flag=1; still \"ok\" \\ path",
            "unicode_escape": "\\u0063c_token=abc; tail",
            "emoji": "😀 cc_flag=2; 结束"
        });
        // A literal \u0063 escape in the wire JSON must be seen as the text "c" by the rules.
        let raw = original
            .to_string()
            .replace(r#"\\u0063c_token"#, r#"\u0063c_token"#);
        assert!(raw.contains(r#""unicode_escape":"\u0063c_token=abc; tail""#));
        let body = assistant_tool_call_body(&raw);

        let (next, hits) =
            sanitize_body(&body, &rules).expect("escaped tool arguments should change");
        let arguments = next["messages"][0]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("function.arguments must remain a JSON string");
        let parsed: Value =
            serde_json::from_str(arguments).expect("sanitized arguments must be valid JSON");
        assert_eq!(
            parsed,
            json!({
                "command": "echo \"quoted\"\nnext still \"ok\" \\ path",
                "unicode_escape": "tail",
                "emoji": "😀 结束"
            })
        );
        assert_eq!(parsed["command"].as_str().unwrap().matches('\n').count(), 1);
        assert_eq!(hits, vec![("cc_*=".to_string(), 3)]);
    }

    #[test]
    fn malformed_tool_arguments_keep_best_effort_raw_sanitization() {
        let rules = cc_parameters_for_all_roles();
        let raw = r#"{"command":"echo cc_flag=1; tail""#;
        let body = assistant_tool_call_body(raw);

        let (next, hits) =
            sanitize_body(&body, &rules).expect("legacy raw fallback should still apply");
        assert_eq!(
            next["messages"][0]["tool_calls"][0]["function"]["arguments"],
            r#"{"command":"echo tail""#
        );
        assert_eq!(hits, vec![("cc_*=".to_string(), 1)]);
    }

    #[test]
    fn sanitizes_top_level_tool_descriptions_only_with_all_role_rules_when_enabled() {
        let rules = RuleSet::compile(vec![
            SanitizeRule {
                id: "brand-all-roles".into(),
                name: "Brand".into(),
                enabled: true,
                match_type: MatchType::Literal,
                pattern: "AcmeCLI".into(),
                replacement: "Assistant".into(),
                repeat: false,
                roles: Vec::new(),
            },
            SanitizeRule {
                id: "system-only".into(),
                name: "System only".into(),
                enabled: true,
                match_type: MatchType::Literal,
                pattern: "KeepInTool".into(),
                replacement: "Removed".into(),
                repeat: false,
                roles: vec![SanitizeRole::System],
            },
        ])
        .expect("rules must compile");

        let chat = json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "AcmeCLI_tool",
                        "description": "Provided by AcmeCLI. KeepInTool.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "AcmeCLI_arg": { "type": "string", "description": "Nested AcmeCLI desc" }
                            }
                        }
                    }
                },
                {
                    "type": "custom",
                    "custom": {
                        "name": "AcmeCLI_custom",
                        "description": "Custom tool from AcmeCLI"
                    }
                }
            ]
        });
        assert!(sanitize_body(&chat, &rules).is_none());
        let (chat_next, chat_hits) = sanitize_body_with_options(
            &chat,
            &rules,
            SanitizeOptions { tool_descriptions: true },
        )
        .expect("chat tool descriptions should be sanitized");
        assert_eq!(chat_next["tools"][0]["function"]["name"], "AcmeCLI_tool");
        assert_eq!(
            chat_next["tools"][0]["function"]["description"],
            "Provided by Assistant. KeepInTool."
        );
        assert_eq!(
            chat_next["tools"][0]["function"]["parameters"]["properties"]["AcmeCLI_arg"]["description"],
            "Nested AcmeCLI desc"
        );
        assert_eq!(chat_next["tools"][1]["custom"]["name"], "AcmeCLI_custom");
        assert_eq!(
            chat_next["tools"][1]["custom"]["description"],
            "Custom tool from Assistant"
        );
        assert_eq!(chat_hits, vec![("AcmeCLI".to_string(), 2)]);

        let anthropic = json!({
            "tools": [{
                "name": "AcmeCLI_read",
                "description": "Read via AcmeCLI. KeepInTool.",
                "input_schema": {
                    "type": "object",
                    "properties": { "path": { "type": "string", "description": "Nested AcmeCLI" } }
                }
            }]
        });
        assert!(sanitize_native_body(&anthropic, WireProtocol::Anthropic, &rules).is_none());
        let (ant_next, ant_hits) = sanitize_native_body_with_options(
            &anthropic,
            WireProtocol::Anthropic,
            &rules,
            SanitizeOptions { tool_descriptions: true },
        )
        .expect("anthropic tool description should be sanitized");
        assert_eq!(ant_next["tools"][0]["name"], "AcmeCLI_read");
        assert_eq!(ant_next["tools"][0]["description"], "Read via Assistant. KeepInTool.");
        assert_eq!(
            ant_next["tools"][0]["input_schema"]["properties"]["path"]["description"],
            "Nested AcmeCLI"
        );
        assert_eq!(ant_hits, vec![("AcmeCLI".to_string(), 1)]);

        let responses = json!({
            "tools": [{
                "type": "function",
                "name": "AcmeCLI_exec",
                "description": "Exec via AcmeCLI",
                "parameters": { "type": "object" }
            }]
        });
        let (resp_next, resp_hits) = sanitize_native_body_with_options(
            &responses,
            WireProtocol::Responses,
            &rules,
            SanitizeOptions { tool_descriptions: true },
        )
        .expect("responses tool description should be sanitized");
        assert_eq!(resp_next["tools"][0]["name"], "AcmeCLI_exec");
        assert_eq!(resp_next["tools"][0]["description"], "Exec via Assistant");
        assert_eq!(resp_hits, vec![("AcmeCLI".to_string(), 1)]);

        let gemini = json!({
            "tools": [
                {
                    "functionDeclarations": [{
                        "name": "AcmeCLI_camel",
                        "description": "Camel AcmeCLI. KeepInTool.",
                        "parameters": { "properties": { "x": { "description": "Nested AcmeCLI" } } }
                    }]
                },
                {
                    "function_declarations": [{
                        "name": "AcmeCLI_snake",
                        "description": "Snake AcmeCLI",
                        "parametersJsonSchema": { "properties": { "y": { "description": "Nested AcmeCLI" } } }
                    }]
                }
            ]
        });
        let (gem_next, gem_hits) = sanitize_native_body_with_options(
            &gemini,
            WireProtocol::Gemini,
            &rules,
            SanitizeOptions { tool_descriptions: true },
        )
        .expect("gemini tool descriptions should be sanitized");
        assert_eq!(gem_next["tools"][0]["functionDeclarations"][0]["name"], "AcmeCLI_camel");
        assert_eq!(
            gem_next["tools"][0]["functionDeclarations"][0]["description"],
            "Camel Assistant. KeepInTool."
        );
        assert_eq!(
            gem_next["tools"][0]["functionDeclarations"][0]["parameters"]["properties"]["x"]["description"],
            "Nested AcmeCLI"
        );
        assert_eq!(gem_next["tools"][1]["function_declarations"][0]["name"], "AcmeCLI_snake");
        assert_eq!(
            gem_next["tools"][1]["function_declarations"][0]["description"],
            "Snake Assistant"
        );
        assert_eq!(
            gem_next["tools"][1]["function_declarations"][0]["parametersJsonSchema"]["properties"]["y"]["description"],
            "Nested AcmeCLI"
        );
        assert_eq!(gem_hits, vec![("AcmeCLI".to_string(), 2)]);
    }
}
