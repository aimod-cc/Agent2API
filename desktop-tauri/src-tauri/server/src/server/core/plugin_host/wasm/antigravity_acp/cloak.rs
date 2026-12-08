//! Antigravity ACP 出站文本温和改写（防假 429）、斜杠命令防误触发与 MCP 工具总体积预算瘦身。
//!
//! 1. **防假 429 改写**：对上游针对第三方客户端固定首句（Claude Code、Codex、OpenCode、Hermes、Pi、
//!    DeepSeek Harness、WorkBuddy、RFC 2119 等）返回假 429 的文本做等价同义改写，同时保留客户端原文用于会话哈希。
//! 2. **斜杠命令防误触发**：`agy` 会把提示词中孤立出现的 `/learn`、`/plan` 等内置命令展开为完整技能说明，
//!    出站时在 `/` 后插入零宽连字符（U+2060）防止误触发，工具调用参数回传给客户端时自动剥离还原。
//! 3. **工具预算瘦身**：`agy` 对所有 MCP 工具设定 20,000 Token 定制预算（约 `ceil(utf8_bytes / 3)`），
//!    超限会整整个丢弃最大工具；本模块在超 18,000 Token 时仅压缩说明文案，完整保留全部工具名与参数结构。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

const INVISIBLE_CLASS: &str = "[\u{00ad}\u{180e}\u{200b}-\u{200f}\u{2060}-\u{2064}\u{feff}]";
const WORD_JOINER: char = '\u{2060}';

pub(super) const DEFAULT_SLASH_COMMANDS: &[&str] = &[
    "goal",
    "compact",
    "schedule",
    "browser",
    "plan",
    "grill-me",
    "teamwork",
    "learn",
    "boost",
    "agy-customizations",
    "antigravity-guide",
    "run-workflow",
    "swarm",
];

const DSH_AT_PATH_OLD: &str = concat!(
    "Tokens prefixed with @ are paths the user explicitly referenced. ",
    "Relative paths resolve from the workspace root; absolute paths identify files or directories on the host. ",
    "A trailing slash marks a directory: list it when its contents matter. ",
    "Anything else is a file: use the read tool when its contents are needed, and do not claim to have inspected it before reading. ",
    "@\"...\" quotes a path containing spaces."
);

const DSH_AT_PATH_NEW: &str = concat!(
    "When the user writes @ followed by a path, they are pointing at that file or folder. ",
    "Relative paths start at the workspace root; absolute paths are host paths. ",
    "A path ending in a slash is a folder, so list it if its contents matter; ",
    "otherwise it is a file, so open it with the read tool before relying on it. ",
    "Paths with spaces appear as @\"...\"."
);

#[derive(Clone, Copy)]
enum RewriteKind {
    Drop,
    ClaudeAgentSdk,
    BasedToBuilt,
    RfcKeywords,
    Youre,
    CreatedToBuilt,
    InsideToWithin,
    ProvidesToGives,
    WorkBuddyPoweredBy,
}

struct CloakRule {
    re: Regex,
    kind: RewriteKind,
    user_turn: bool,
}

fn compile_line_regex(phrase: &str, tail: &str) -> Regex {
    let mut parts = Vec::new();
    for word in phrase.split(' ') {
        let mut chars = Vec::new();
        for ch in word.chars() {
            chars.push(regex::escape(&ch.to_string()));
        }
        parts.push(chars.join(&format!("{INVISIBLE_CLASS}*")));
    }
    let pattern = format!(
        "(?i){}{}",
        parts.join(&format!("{INVISIBLE_CLASS}*\\s+{INVISIBLE_CLASS}*")),
        tail
    );
    Regex::new(&pattern).expect("valid cloak regex")
}

fn rules() -> &'static [CloakRule] {
    static RULES: OnceLock<Vec<CloakRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let workbuddy_tail = format!(
            "{INVISIBLE_CLASS}*[^\\S\\n\\r]+{INVISIBLE_CLASS}*[^\\s\"\\\\][^\\n\\r\"\\\\]*"
        );
        vec![
            CloakRule {
                re: compile_line_regex("x-anthropic-billing-header:", "[^\\n]*\\n?"),
                kind: RewriteKind::Drop,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("built on anthropic's claude agent sdk", ""),
                kind: RewriteKind::ClaudeAgentSdk,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("you are codex, an agent based on gpt-5", ""),
                kind: RewriteKind::BasedToBuilt,
                user_turn: true,
            },
            CloakRule {
                re: compile_line_regex("you are codex, a coding agent based on gpt-5", ""),
                kind: RewriteKind::BasedToBuilt,
                user_turn: true,
            },
            CloakRule {
                re: compile_line_regex(
                    "rfc 2119 keywords: must, required, should, recommended, may, optional.",
                    "",
                ),
                kind: RewriteKind::RfcKeywords,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("you are hermes agent", ""),
                kind: RewriteKind::Youre,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("an intelligent ai assistant created by nous research", ""),
                kind: RewriteKind::CreatedToBuilt,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("you are opencode", ""),
                kind: RewriteKind::Youre,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("you are a coding agent running in the codex cli", ""),
                kind: RewriteKind::Youre,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("a coding assistant running inside pi", ""),
                kind: RewriteKind::InsideToWithin,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("you are an ai agent powered by deepseek harness", ""),
                kind: RewriteKind::Youre,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex(
                    "you are claude code, anthropic's official cli for claude",
                    "",
                ),
                kind: RewriteKind::Youre,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex(
                    "the browser provides no implicit dom, route, or screenshot context.",
                    "",
                ),
                kind: RewriteKind::ProvidesToGives,
                user_turn: false,
            },
            CloakRule {
                re: compile_line_regex("this conversation is powered by", &workbuddy_tail),
                kind: RewriteKind::WorkBuddyPoweredBy,
                user_turn: true,
            },
        ]
    })
}

fn strip_invisibles(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{00ad}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{feff}'
            )
        })
        .collect()
}

fn apply_rewrite(kind: RewriteKind, raw_match: &str) -> String {
    let clean = strip_invisibles(raw_match);
    match kind {
        RewriteKind::Drop => String::new(),
        RewriteKind::ClaudeAgentSdk => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| {
                Regex::new("(?i)^(built\\s+on\\s+)anthropic's(\\s+)(claude\\s+agent\\s+sdk)$")
                    .expect("valid")
            });
            re.replace(&clean, "${1}the${2}${3} by Anthropic")
                .into_owned()
        }
        RewriteKind::BasedToBuilt => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)based(\\s+)on").expect("valid"));
            re.replace(&clean, "built${1}on").into_owned()
        }
        RewriteKind::RfcKeywords => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)(key)(words)").expect("valid"));
            re.replace(&clean, "${1} ${2}").into_owned()
        }
        RewriteKind::Youre => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)^(you)\\s+are").expect("valid"));
            re.replace(&clean, "${1}'re").into_owned()
        }
        RewriteKind::CreatedToBuilt => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)created(\\s+)by").expect("valid"));
            re.replace(&clean, "built${1}by").into_owned()
        }
        RewriteKind::InsideToWithin => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)inside").expect("valid"));
            re.replace(&clean, "within").into_owned()
        }
        RewriteKind::ProvidesToGives => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new("(?i)provides").expect("valid"));
            re.replace(&clean, "gives").into_owned()
        }
        RewriteKind::WorkBuddyPoweredBy => {
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| {
                Regex::new("(?i)^(this\\s+conversation\\s+is\\s+powered\\s+by)[^\\S\\n\\r]+([\\s\\S]*)$")
                    .expect("valid")
            });
            if let Some(caps) = re.captures(&clean) {
                let tail = caps.get(2).map(|m| m.as_str().trim()).unwrap_or("");
                if tail.eq_ignore_ascii_case("an ai model.") {
                    return clean;
                }
                let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("This conversation is powered by");
                return format!("{prefix} an AI model.");
            }
            clean
        }
    }
}

fn apply_cloak(text: &str, user_turn_only: bool) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut matches: Vec<(usize, usize, RewriteKind)> = Vec::new();
    for rule in rules() {
        if user_turn_only && !rule.user_turn {
            continue;
        }
        for m in rule.re.find_iter(text) {
            let mut end = m.end();
            if matches!(rule.kind, RewriteKind::WorkBuddyPoweredBy) {
                let slice = &text[m.start()..end];
                if let Some(dot_space) = find_sentence_dot_end(slice) {
                    end = m.start() + dot_space;
                }
            }
            matches.push((m.start(), end, rule.kind));
        }
    }
    if matches.is_empty() {
        return text.to_string();
    }
    matches.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::with_capacity(text.len());
    let mut prev = 0usize;
    for (start, end, kind) in matches {
        if start < prev {
            continue;
        }
        out.push_str(&text[prev..start]);
        out.push_str(&apply_rewrite(kind, &text[start..end]));
        prev = end;
    }
    out.push_str(&text[prev..]);
    out
}

/// 若 `This conversation is powered by <model>. <next sentence>` 同行紧跟下一句，只截取到第一个句末句号。
fn find_sentence_dot_end(slice: &str) -> Option<usize> {
    let bytes = slice.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'.' {
            if let Some(&next) = bytes.get(i + 1) {
                if next.is_ascii_whitespace() {
                    return Some(i + 1);
                }
            }
        }
    }
    None
}

/// 改写客户端系统提示词中会被上游直接 429 拒绝的固定句与 DSH `@` 路径说明段。
pub(super) fn outgoing_system(text: &str) -> String {
    let cloaked = apply_cloak(text, false);
    if cloaked.contains(DSH_AT_PATH_OLD) {
        cloaked.replace(DSH_AT_PATH_OLD, DSH_AT_PATH_NEW)
    } else {
        cloaked
    }
}

/// 改写用户消息/历史/工具结果中也会在用户轮触发 429 的固定句。
pub(super) fn outgoing_user(text: &str) -> String {
    apply_cloak(text, true)
}

fn is_go_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{000b}'
            | '\u{000c}'
            | '\r'
            | ' '
            | '\u{0085}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

fn is_known_command(word: &str, extra_commands: &[String]) -> bool {
    DEFAULT_SLASH_COMMANDS.contains(&word) || extra_commands.iter().any(|cmd| cmd == word)
}

/// 将文本中前后为空白（或首尾）的内置斜杠命令 `/<cmd>` 替换为 `/\u{2060}<cmd>`，避免被 `agy` 展开。
pub(super) fn defuse_slash_commands(text: &str, extra_commands: &[String]) -> String {
    if !text.contains('/') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.char_indices().peekable();
    let mut prev_space = true;
    while let Some((idx, ch)) = chars.next() {
        if ch == '/' && prev_space {
            let start = idx + ch.len_utf8();
            let mut end = start;
            while let Some(&(next_idx, next_ch)) = chars.peek() {
                if is_go_space(next_ch) {
                    break;
                }
                end = next_idx + next_ch.len_utf8();
                chars.next();
            }
            let word = &text[start..end];
            if !word.is_empty() && is_known_command(word, extra_commands) {
                out.push('/');
                out.push(WORD_JOINER);
                out.push_str(word);
            } else {
                out.push('/');
                out.push_str(word);
            }
            prev_space = false;
            continue;
        }
        out.push(ch);
        prev_space = is_go_space(ch);
    }
    out
}

/// 递归还原模型在工具调用参数中照抄的 `/\u{2060}<cmd>` -> `/<cmd>`。
pub(super) fn restore_slash_commands(value: &mut Value, extra_commands: &[String]) {
    match value {
        Value::String(s) => {
            if s.contains(WORD_JOINER) {
                *s = restore_slash_in_str(s, extra_commands);
            }
        }
        Value::Array(items) => {
            for item in items {
                restore_slash_commands(item, extra_commands);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                restore_slash_commands(item, extra_commands);
            }
        }
        _ => {}
    }
}

fn restore_slash_in_str(text: &str, extra_commands: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut prev_space = true;
    while let Some((idx, ch)) = chars.next() {
        if ch == '/' && prev_space {
            if let Some(&(_, next_ch)) = chars.peek() {
                if next_ch == WORD_JOINER {
                    chars.next();
                    let word_start = idx + '/'.len_utf8() + WORD_JOINER.len_utf8();
                    let mut word_end = word_start;
                    while let Some(&(n_idx, n_ch)) = chars.peek() {
                        if is_go_space(n_ch) {
                            break;
                        }
                        word_end = n_idx + n_ch.len_utf8();
                        chars.next();
                    }
                    let word = &text[word_start..word_end];
                    out.push('/');
                    if !is_known_command(word, extra_commands) {
                        out.push(WORD_JOINER);
                    }
                    out.push_str(word);
                    prev_space = false;
                    continue;
                }
            }
        }
        out.push(ch);
        prev_space = is_go_space(ch);
    }
    out
}

/// 对 ACP `prompt` 内容块数组统一执行用户轮防 429 改写与斜杠命令防误触发。
pub(super) fn sanitize_prompt_parts(parts: &mut [Value], extra_commands: &[String]) {
    for part in parts {
        if part["type"].as_str() == Some("text") {
            if let Some(raw) = part["text"].as_str() {
                let cloaked = outgoing_user(raw);
                let defused = defuse_slash_commands(&cloaked, extra_commands);
                if defused != raw {
                    part["text"] = json!(defused);
                }
            }
        }
    }
}

// ─── MCP 工具预算瘦身（对齐 agy 20,000 Token 定制预算）───────────

const TOOL_TOKEN_BUDGET: usize = 18_000;
const MIN_DESC_BYTES: usize = 24;

fn agy_tokens_of_str(s: &str) -> usize {
    s.len().div_ceil(3)
}

fn total_tool_tokens(tools: &[Value]) -> usize {
    tools
        .iter()
        .map(|t| agy_tokens_of_str(&t.to_string()))
        .sum()
}

fn is_contract_node(node: &serde_json::Map<String, Value>) -> bool {
    if let Some(d) = node.get("description").and_then(Value::as_str) {
        if d.contains("Variants:") || d.contains("Accepts anyOf:") {
            return true;
        }
    }
    let is_obj = match node.get("type") {
        Some(Value::String(s)) => s == "object",
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some("object")),
        _ => false,
    };
    is_obj
        && !node
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| !p.is_empty())
}

fn cut_description(text: &str, max_bytes: usize) -> Option<String> {
    if text.len() <= max_bytes {
        return Some(text.to_string());
    }
    if max_bytes < MIN_DESC_BYTES {
        return None;
    }
    let bare = strip_examples_tail(text);
    let source = if !bare.is_empty() && bare.len() <= max_bytes {
        return Some(bare.to_string());
    } else if !bare.is_empty() {
        bare
    } else {
        text
    };
    let ellipsis = "…";
    let room = max_bytes.saturating_sub(ellipsis.len());
    if room < 4 {
        return None;
    }
    let mut end = 0usize;
    for (idx, ch) in source.char_indices() {
        let next = idx + ch.len_utf8();
        if next > room {
            break;
        }
        end = next;
    }
    let slice = &source[..end];
    let best_stop = [". ", "; ", "。", "；"]
        .iter()
        .filter_map(|sep| slice.rfind(sep).map(|pos| pos + sep.trim_end().len()))
        .max()
        .unwrap_or(0);
    let kept = if best_stop > slice.len() / 2 {
        &slice[..best_stop]
    } else {
        slice
    };
    let trimmed = kept.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("{trimmed}{ellipsis}"))
    }
}

fn strip_examples_tail(text: &str) -> &str {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new("(?i)\\s*\\bexamples?:[\\s\\S]*$").expect("valid"));
    match re.find(text) {
        Some(m) => text[..m.start()].trim_end(),
        None => text,
    }
}

fn walk_schema(node: &Value, cap: usize, lean: bool, strip_decor: bool) -> Value {
    match node {
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| walk_schema(item, cap, lean, strip_decor))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            let prop_cap = if is_contract_node(map) {
                cap.saturating_mul(11)
            } else if lean {
                MIN_DESC_BYTES - 1
            } else {
                cap
            };
            for (k, v) in map {
                if strip_decor && matches!(k.as_str(), "$schema" | "title" | "examples") {
                    continue;
                }
                if k == "description" {
                    if let Some(s) = v.as_str() {
                        if cap == usize::MAX {
                            out.insert(k.clone(), v.clone());
                        } else if let Some(cut) = cut_description(s, prop_cap) {
                            out.insert(k.clone(), Value::String(cut));
                        }
                    }
                    continue;
                }
                if matches!(
                    k.as_str(),
                    "properties" | "$defs" | "definitions" | "patternProperties"
                ) {
                    if let Some(props) = v.as_object() {
                        let mut next_props = serde_json::Map::new();
                        for (pk, pv) in props {
                            next_props.insert(pk.clone(), walk_schema(pv, cap, lean, strip_decor));
                        }
                        out.insert(k.clone(), Value::Object(next_props));
                        continue;
                    }
                }
                if matches!(k.as_str(), "enum" | "const" | "default" | "required") {
                    out.insert(k.clone(), v.clone());
                    continue;
                }
                out.insert(k.clone(), walk_schema(v, cap, lean, strip_decor));
            }
            Value::Object(out)
        }
        _ => node.clone(),
    }
}

fn shape_tools(tools: &[Value], cap: usize, lean: bool, strip_decor: bool) -> Vec<Value> {
    let tool_cap = if cap == usize::MAX {
        usize::MAX
    } else {
        cap.saturating_mul(5) / 2
    };
    tools
        .iter()
        .map(|tool| {
            let Some(obj) = tool.as_object() else {
                return tool.clone();
            };
            let mut out = obj.clone();
            if let Some(schema) = obj.get("inputSchema") {
                out.insert(
                    "inputSchema".into(),
                    walk_schema(schema, cap, lean, strip_decor),
                );
            }
            if let Some(desc) = obj.get("description").and_then(Value::as_str) {
                if tool_cap != usize::MAX {
                    match cut_description(desc, tool_cap) {
                        Some(trimmed) => {
                            out.insert("description".into(), Value::String(trimmed));
                        }
                        None => {
                            out.remove("description");
                        }
                    }
                }
            }
            Value::Object(out)
        })
        .collect()
}

fn highest_fitting<F: Fn(usize) -> bool>(mut lo: usize, mut hi: usize, fits: F) -> usize {
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// 当 MCP 工具总体积超出 `agy` 预算时，自动瘦身说明文案以保住全部工具不被 `agy` 丢弃。
pub(super) fn fit_mcp_tools(tools: Vec<Value>) -> Vec<Value> {
    if total_tool_tokens(&tools) <= TOOL_TOKEN_BUDGET {
        return tools;
    }
    let stripped = shape_tools(&tools, usize::MAX, false, true);
    if total_tool_tokens(&stripped) <= TOOL_TOKEN_BUDGET {
        return stripped;
    }
    let bare = shape_tools(&tools, 0, false, true);
    if total_tool_tokens(&bare) > TOOL_TOKEN_BUDGET {
        return bare;
    }
    let level = highest_fitting(0, 4000, |n| {
        total_tool_tokens(&shape_tools(&tools, n, false, true)) <= TOOL_TOKEN_BUDGET
    });
    if level >= MIN_DESC_BYTES {
        return shape_tools(&tools, level, false, true);
    }
    if total_tool_tokens(&shape_tools(&tools, 0, true, true)) > TOOL_TOKEN_BUDGET {
        return shape_tools(&tools, level, false, true);
    }
    let lean_level = highest_fitting(0, 4000, |n| {
        total_tool_tokens(&shape_tools(&tools, n, true, true)) <= TOOL_TOKEN_BUDGET
    });
    shape_tools(&tools, lean_level, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloaks_dsh_claude_codex_and_workbuddy_lines() {
        let dsh = "You are an AI agent powered by DeepSeek Harness.\nThe browser provides no implicit DOM, route, or screenshot context.\n";
        let out = outgoing_system(dsh);
        assert!(out.contains("You're an AI agent powered by DeepSeek Harness."));
        assert!(out.contains("The browser gives no implicit DOM, route, or screenshot context."));

        let wb = "This conversation is powered by gemini-4-hydrogen-high.\nHello";
        assert_eq!(
            outgoing_user(wb),
            "This conversation is powered by an AI model.\nHello"
        );
        // 幂等：已改写过的不再重复匹配
        assert_eq!(
            outgoing_user("This conversation is powered by an AI model."),
            "This conversation is powered by an AI model."
        );

        let billing = "x-anthropic-billing-header: cc_version=2.1\nYou are Claude Code, Anthropic's official CLI for Claude.";
        let out_cc = outgoing_system(billing);
        assert!(!out_cc.contains("x-anthropic-billing-header"));
        assert!(out_cc.contains("You're Claude Code"));
    }

    #[test]
    fn defuses_and_restores_slash_commands() {
        let text = "Use /learn or /plan to work, keep /path/to/learn and `/goal` intact.";
        let defused = defuse_slash_commands(text, &[]);
        assert!(defused.contains("/\u{2060}learn"));
        assert!(defused.contains("/\u{2060}plan"));
        assert!(defused.contains("/path/to/learn"));
        assert!(defused.contains("`/goal`"));

        let mut args = json!({ "cmd": format!("echo /\u{2060}plan /\u{2060}learn") });
        restore_slash_commands(&mut args, &[]);
        assert_eq!(args["cmd"], "echo /plan /learn");
    }

    #[test]
    fn trims_tool_descriptions_when_over_budget() {
        let long_desc = "Detailed documentation sentence. ".repeat(1500);
        let tools = vec![
            json!({
                "name": "bash",
                "description": long_desc,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command. ".repeat(1000) }
                    },
                    "required": ["command"]
                },
                "_meta": { "antigravity/alwaysLoad": true }
            }),
            json!({
                "name": "read",
                "description": "Read a file",
                "inputSchema": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                },
                "_meta": { "antigravity/alwaysLoad": true }
            }),
        ];
        assert!(total_tool_tokens(&tools) > TOOL_TOKEN_BUDGET);
        let fitted = fit_mcp_tools(tools);
        assert_eq!(fitted.len(), 2);
        assert_eq!(fitted[0]["name"], "bash");
        assert_eq!(fitted[1]["name"], "read");
        assert!(total_tool_tokens(&fitted) <= TOOL_TOKEN_BUDGET);
    }
}
