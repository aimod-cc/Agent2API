use serde_json::Value;

use crate::server::core::protocol::native::WireProtocol;

use super::{sanitize_string, Hits, RuleSet, SanitizeOptions, SanitizeRole, TextScope};

pub fn sanitize_native_body(
    body: &Value,
    protocol: WireProtocol,
    rules: &RuleSet,
) -> Option<(Value, Vec<(String, usize)>)> {
    sanitize_native_body_with_options(body, protocol, rules, SanitizeOptions::default())
}

pub fn sanitize_native_body_with_options(
    body: &Value,
    protocol: WireProtocol,
    rules: &RuleSet,
    options: SanitizeOptions,
) -> Option<(Value, Vec<(String, usize)>)> {
    if rules.entries().iter().all(|rule| !rule.enabled) {
        return None;
    }
    if protocol == WireProtocol::Chat {
        return super::sanitize_body_with_options(body, rules, options);
    }
    if protocol == WireProtocol::Gemini {
        let mut next = body.clone();
        let mut hits = Hits::default();
        let mut changed = false;
        for sys_key in ["systemInstruction", "system_instruction"] {
            if let Some(parts) = next
                .get_mut(sys_key)
                .and_then(|s| s.get_mut("parts"))
                .and_then(Value::as_array_mut)
            {
                changed |= sanitize_gemini_parts(parts, Some(SanitizeRole::System), rules, &mut hits);
            }
        }
        if let Some(contents) = next.get_mut("contents").and_then(Value::as_array_mut) {
            for item in contents {
                let role = match item.get("role").and_then(Value::as_str).unwrap_or("") {
                    "model" | "assistant" => Some(SanitizeRole::Assistant),
                    "system" => Some(SanitizeRole::System),
                    "tool" | "function" => Some(SanitizeRole::Tool),
                    _ => Some(SanitizeRole::User),
                };
                if let Some(parts) = item.get_mut("parts").and_then(Value::as_array_mut) {
                    changed |= sanitize_gemini_parts(parts, role, rules, &mut hits);
                }
            }
        }
        if options.tool_descriptions {
            if let Some(tools) = next.get_mut("tools") {
                changed |= sanitize_gemini_tools(tools, rules, &mut hits);
            }
        }
        return changed.then(|| (next, hits.into_sorted()));
    }
    let mut next = body.clone();
    let mut hits = Hits::default();
    let mut changed = false;
    let (system, messages) = match protocol {
        WireProtocol::Anthropic => ("system", "messages"),
        WireProtocol::Responses => ("instructions", "input"),
        WireProtocol::Chat | WireProtocol::Gemini => return None,
    };
    if let Some(value) = next.get_mut(system) {
        changed |= content(value, Some(SanitizeRole::System), rules, &mut hits);
    }
    if let Some(input) = next.get_mut(messages) {
        match input {
            Value::String(text) => {
                changed |= sanitize_string(
                    text,
                    rules,
                    &mut hits,
                    scope(Some(SanitizeRole::User), true),
                )
            }
            Value::Array(items) => {
                for item in items {
                    let role = item
                        .get("role")
                        .and_then(Value::as_str)
                        .and_then(SanitizeRole::parse);
                    let kind = item
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(value) = item.get_mut("content") {
                        changed |= content(value, role, rules, &mut hits);
                    }
                    match kind.as_str() {
                        "function_call" | "custom_tool_call" => {
                            let key = if kind == "function_call" {
                                "arguments"
                            } else {
                                "input"
                            };
                            if let Some(Value::String(text)) = item.get_mut(key) {
                                changed |= sanitize_string(
                                    text,
                                    rules,
                                    &mut hits,
                                    scope(Some(SanitizeRole::Assistant), false),
                                );
                            }
                        }
                        "function_call_output" | "custom_tool_call_output" => {
                            if let Some(value) = item.get_mut("output") {
                                changed |=
                                    content(value, Some(SanitizeRole::Tool), rules, &mut hits);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if options.tool_descriptions {
        if let Some(tools) = next.get_mut("tools") {
            changed |= sanitize_top_level_tools(tools, rules, &mut hits);
        }
    }
    changed.then(|| (next, hits.into_sorted()))
}

fn sanitize_top_level_tools(tools: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    let Some(list) = tools.as_array_mut() else {
        return false;
    };
    let tool_scope = scope(None, false);
    let mut changed = false;
    for tool in list {
        if let Some(Value::String(desc)) = tool.get_mut("description") {
            changed |= sanitize_string(desc, rules, hits, tool_scope);
        }
    }
    changed
}

fn sanitize_gemini_tools(tools: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    let Some(list) = tools.as_array_mut() else {
        return false;
    };
    let tool_scope = scope(None, false);
    let mut changed = false;
    for tool in list {
        for key in ["functionDeclarations", "function_declarations"] {
            if let Some(declarations) = tool.get_mut(key).and_then(Value::as_array_mut) {
                for decl in declarations {
                    if let Some(Value::String(desc)) = decl.get_mut("description") {
                        changed |= sanitize_string(desc, rules, hits, tool_scope);
                    }
                }
            }
        }
    }
    changed
}

fn scope(role: Option<SanitizeRole>, content: bool) -> TextScope {
    TextScope { role, content }
}

fn content(
    value: &mut Value,
    role: Option<SanitizeRole>,
    rules: &RuleSet,
    hits: &mut Hits,
) -> bool {
    match value {
        Value::String(text) => sanitize_string(text, rules, hits, scope(role, true)),
        Value::Array(parts) => {
            let mut changed = false;
            for part in parts {
                if let Value::String(text) = part {
                    changed |= sanitize_string(text, rules, hits, scope(role, true));
                    continue;
                }
                match part.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" | "input_text" | "output_text" => {
                        if let Some(Value::String(text)) = part.get_mut("text") {
                            changed |= sanitize_string(text, rules, hits, scope(role, true));
                        }
                    }
                    "tool_result" => {
                        if let Some(value) = part.get_mut("content") {
                            changed |= content(value, Some(SanitizeRole::Tool), rules, hits);
                        }
                    }
                    "tool_use" => {
                        if let Some(input) = part.get_mut("input") {
                            changed |= arguments(input, rules, hits);
                        }
                    }
                    // 思考签名、加密块和未知原生块不参与文本清理。
                    _ => {}
                }
            }
            changed
        }
        _ => false,
    }
}

fn arguments(value: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    match value {
        Value::String(text) => sanitize_string(
            text,
            rules,
            hits,
            scope(Some(SanitizeRole::Assistant), false),
        ),
        Value::Array(items) => items.iter_mut().fold(false, |changed, value| {
            arguments(value, rules, hits) || changed
        }),
        Value::Object(object) => object.values_mut().fold(false, |changed, value| {
            arguments(value, rules, hits) || changed
        }),
        _ => false,
    }
}

fn sanitize_gemini_parts(
    parts: &mut [Value],
    role: Option<SanitizeRole>,
    rules: &RuleSet,
    hits: &mut Hits,
) -> bool {
    let mut changed = false;
    for part in parts {
        if crate::server::core::protocol::gemini::part_is_thought_or_signed(part) {
            continue;
        }
        if let Some(Value::String(text)) = part.get_mut("text") {
            changed |= sanitize_string(text, rules, hits, scope(role, true));
        }
        for fc_key in ["functionCall", "function_call"] {
            if let Some(args) = part.get_mut(fc_key).and_then(|fc| fc.get_mut("args")) {
                changed |= arguments(args, rules, hits);
            }
        }
        for fr_key in ["functionResponse", "function_response"] {
            if let Some(fr) = part.get_mut(fr_key).and_then(Value::as_object_mut) {
                if let Some(resp) = fr.get_mut("response") {
                    changed |= sanitize_tool_value(resp, rules, hits);
                }
                if let Some(subparts) = fr.get_mut("parts").and_then(Value::as_array_mut) {
                    changed |=
                        sanitize_gemini_parts(subparts, Some(SanitizeRole::Tool), rules, hits);
                }
            }
        }
    }
    changed
}

fn sanitize_tool_value(value: &mut Value, rules: &RuleSet, hits: &mut Hits) -> bool {
    match value {
        Value::String(text) => {
            sanitize_string(text, rules, hits, scope(Some(SanitizeRole::Tool), true))
        }
        Value::Array(items) => items.iter_mut().fold(false, |changed, item| {
            sanitize_tool_value(item, rules, hits) || changed
        }),
        Value::Object(map) => map.values_mut().fold(false, |changed, item| {
            sanitize_tool_value(item, rules, hits) || changed
        }),
        _ => false,
    }
}
