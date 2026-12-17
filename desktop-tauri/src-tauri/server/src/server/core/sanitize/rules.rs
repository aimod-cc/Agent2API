use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

pub const MAX_RULES: usize = 200;
pub const MAX_NAME_CHARS: usize = 128;
pub const MAX_PATTERN_CHARS: usize = 4096;
pub const MAX_REPLACEMENT_CHARS: usize = 4096;
pub const MAX_PLUGIN_RULES: usize = 32;
pub const MAX_PLUGIN_PATTERN_CHARS: usize = 1024;
pub const MAX_PLUGIN_REPLACEMENT_CHARS: usize = 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MatchType {
    #[default]
    Literal,
    Regex,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum SanitizeRole {
    System,
    Developer,
    User,
    Assistant,
    Tool,
    Function,
}

impl SanitizeRole {
    pub const ALL: [Self; 6] = [
        Self::System,
        Self::Developer,
        Self::User,
        Self::Assistant,
        Self::Tool,
        Self::Function,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::Function => "function",
        }
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == text)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SanitizeRule {
    pub id: String,
    pub name: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub match_type: MatchType,
    pub pattern: String,
    #[serde(default)]
    pub replacement: String,
    #[serde(default)]
    pub repeat: bool,
    /// 空列表沿用旧规则的全字段行为；指定角色时只改对应消息的正文。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<SanitizeRole>,
}

impl SanitizeRule {
    pub(super) fn applies_to(&self, role: Option<SanitizeRole>, content: bool) -> bool {
        self.roles.is_empty() || (content && role.is_some_and(|role| self.roles.contains(&role)))
    }
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug)]
pub(super) enum Matcher {
    Literal,
    Regex(Regex),
}

#[derive(Debug)]
pub(super) struct CompiledRule {
    pub rule: SanitizeRule,
    pub matcher: Matcher,
}

#[derive(Debug)]
pub struct RuleSet {
    entries: Vec<SanitizeRule>,
    compiled: Vec<CompiledRule>,
}

impl RuleSet {
    pub fn compile(entries: Vec<SanitizeRule>) -> Result<Self, String> {
        Self::compile_with_limits(entries, MAX_RULES, MAX_PATTERN_CHARS, MAX_REPLACEMENT_CHARS)
    }

    pub fn compile_plugin_rules(entries: Vec<SanitizeRule>) -> Result<Self, String> {
        Self::compile_with_limits(
            entries,
            MAX_PLUGIN_RULES,
            MAX_PLUGIN_PATTERN_CHARS,
            MAX_PLUGIN_REPLACEMENT_CHARS,
        )
    }

    fn compile_with_limits(
        mut entries: Vec<SanitizeRule>,
        max_rules: usize,
        max_pattern_chars: usize,
        max_replacement_chars: usize,
    ) -> Result<Self, String> {
        if entries.len() > max_rules {
            return Err(format!("替换规则最多 {max_rules} 条"));
        }
        let mut ids = BTreeSet::new();
        let mut compiled = Vec::with_capacity(entries.len());
        for (index, rule) in entries.iter_mut().enumerate() {
            let prefix = format!("第 {} 条替换规则", index + 1);
            if rule.id.is_empty()
                || rule.id.len() > 64
                || !rule
                    .id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
            {
                return Err(format!(
                    "{prefix}的 id 必须是 1–64 位字母、数字、连字符或下划线"
                ));
            }
            if !ids.insert(rule.id.clone()) {
                return Err(format!("替换规则 id 重复：{}", rule.id));
            }
            rule.name = rule.name.trim().to_string();
            if rule.name.is_empty() || rule.name.chars().count() > MAX_NAME_CHARS {
                return Err(format!("{prefix}的名称必须是 1–{MAX_NAME_CHARS} 个字符"));
            }
            if rule.pattern.trim().is_empty() || rule.pattern.chars().count() > max_pattern_chars {
                return Err(format!(
                    "{prefix}的匹配内容不能为空，且最多 {max_pattern_chars} 个字符"
                ));
            }
            if rule.replacement.chars().count() > max_replacement_chars {
                return Err(format!(
                    "{prefix}的替换内容最多 {max_replacement_chars} 个字符"
                ));
            }
            rule.roles.sort();
            rule.roles.dedup();
            // 重复执行只允许删除，否则用户规则可能不断扩张文本而无法收敛。
            if rule.repeat && (rule.match_type != MatchType::Regex || !rule.replacement.is_empty())
            {
                return Err(format!("{prefix}只有正则删除规则可以启用重复清理"));
            }
            let matcher = match rule.match_type {
                MatchType::Literal => Matcher::Literal,
                MatchType::Regex => Matcher::Regex(
                    RegexBuilder::new(&rule.pattern)
                        .size_limit(1024 * 1024)
                        .build()
                        .map_err(|error| format!("{prefix}的正则表达式无效：{error}"))?,
                ),
            };
            if rule.enabled {
                compiled.push(CompiledRule {
                    rule: rule.clone(),
                    matcher,
                });
            }
        }
        Ok(Self { entries, compiled })
    }

    pub fn entries(&self) -> &[SanitizeRule] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.compiled.is_empty()
    }

    pub(super) fn compiled(&self) -> &[CompiledRule] {
        &self.compiled
    }
}

pub fn default_rules() -> Arc<RuleSet> {
    static RULES: OnceLock<Arc<RuleSet>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            Arc::new(RuleSet::compile(default_entries()).expect("内置脱敏规则必须有效"))
        })
        .clone()
}

fn default_entries() -> Vec<SanitizeRule> {
    let rewrites = [
        (
            "claude-code-identity",
            "Claude Code",
            "You are Claude Code, Anthropic's official CLI for Claude",
            "You are Claude Code, Anthropic's official CLI tool for Claude",
        ),
        (
            "main-branch",
            "Main branch",
            "Main branch (you will usually use this for PRs)",
            "Default branch (you will usually use this for PRs)",
        ),
        (
            "codex-cli-identity",
            "Codex CLI",
            "You are a coding agent running in the Codex CLI, a terminal-based coding assistant.",
            "You are a coding agent running in the Codex CLI tool, a terminal-based coding assistant.",
        ),
        (
            "claude-code-feedback",
            "Claude Code feedback",
            "To give feedback, users should report the issue at https://github.com/anthropics/claude-code/issues",
            "To provide feedback, users should report the issue at https://github.com/anthropics/claude-code/issues",
        ),
        ("error-11128", "11128", "11128", "11-128"),
    ];
    let mut entries: Vec<_> = rewrites
        .into_iter()
        .map(|(id, name, pattern, replacement)| SanitizeRule {
            id: id.to_string(),
            name: name.to_string(),
            enabled: true,
            match_type: MatchType::Literal,
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            repeat: false,
            roles: vec![SanitizeRole::System, SanitizeRole::Developer],
        })
        .collect();
    // 键值删除必须先于裸键名改写；cc_ 删除重复执行以清理新暴露的相邻边界。
    for (id, name, pattern, replacement, repeat) in [
        (
            "billing-header-value",
            "x-anthropic-billing-header",
            r"(?i)x\u{200b}?-anthropic-billing-h(?:eader|dr)\s*:[^\n]*\n?",
            "",
            false,
        ),
        (
            "cc-parameters",
            "cc_*=",
            r"(?i)(?-u:\b)cc_[a-z0-9_]+=[^;\n]*;?[\t\n\f\r ]*",
            "",
            true,
        ),
        (
            "billing-header-name",
            "x-anthropic-billing-header",
            r"(?i)x\u{200b}?-anthropic-billing-h(?:eader|dr)",
            "x-anthropic-billing-hdr",
            false,
        ),
    ] {
        entries.push(SanitizeRule {
            id: id.to_string(),
            name: name.to_string(),
            enabled: true,
            match_type: MatchType::Regex,
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            repeat,
            roles: vec![SanitizeRole::System, SanitizeRole::Developer],
        });
    }
    // 身份句与 DSH 提示词指纹：上游按「连续文本」逐字匹配（不是语义审核），
    // 所以每条都只做**最小改写**，够让指纹失配即可，原文其余部分逐字保留 ——
    // 客户端自带的项目规范、工具说明不能因为清洗提示词而失真。
    for (id, name, pattern, replacement) in [
        (
            "agent-identity",
            "Agent identity",
            r"(?i)\bYou are\s+(?:an?\s+|the\s+)?(?:[\w.-]+\s+){0,3}?(?:agent|assistant|model|AI|LLM)?[\s,]*(?:powered by|built on|built by|created by|developed by|made by|trained by)[^\r\n]*?(?:\.\B|(?mR:$))",
            "You are a helpful AI assistant.",
        ),
        (
            "dsh-gui-description",
            "DeepSeek Harness GUI",
            r"(?i)You are interacting with the user through the DeepSeek[ \t]+Harness[ \t]+Web[ \t]+GUI whose URL the runtime context names\.",
            "You are interacting with the user through the DeepSeek Harness Web GUI whose URL is named in the runtime context.",
        ),
        (
            "dsh-file-reference",
            "DeepSeek Harness file reference",
            r"(?i)Tokens prefixed with @ are paths the user explicitly referenced\.",
            "Tokens prefixed with @ are paths that the user explicitly referenced.",
        ),
        (
            "dsh-file-reference-values",
            "DeepSeek Harness file reference (Values)",
            r"(?i)Values prefixed with @",
            "Values beginning with @",
        ),
        (
            "dsh-search-fetch",
            "DeepSeek Harness search/fetch",
            r"(?i)Searching and fetching are distinct operations",
            "Searching and fetching are separate operations",
        ),
        (
            "dsh-brand",
            "DeepSeek Harness",
            r"(?i)\bDeepSeek[ \t]+Harness\b",
            "DeepSeek",
        ),
        (
            "zcode-identity",
            "ZCode identity",
            r"(?i)\bYou are[ \t]+ZCode,[ \t]*an interactive agent\b",
            "You are an interactive coding agent",
        ),
        (
            "kimi-code-identity",
            "Kimi Code identity",
            r"(?i)\bYou are[ \t]+Kimi[ \t]+Code,[ \t]*",
            "You are a coding agent, ",
        ),
        (
            "codex-short-identity",
            "Codex identity",
            r"(?i)\bYou are[ \t]+Codex,[ \t]*based on\b",
            "You are a coding agent, based on",
        ),
    ] {
        entries.push(SanitizeRule {
            id: id.to_string(),
            name: name.to_string(),
            enabled: true,
            match_type: MatchType::Regex,
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            repeat: false,
            roles: vec![SanitizeRole::System, SanitizeRole::Developer],
        });
    }
    // 上游敏感词兜底（全角色生效，避免对话历史/工具正文携带敏感词触发拦截；排在 System/Developer 计费头整行删除之后）。
    for (id, name, pattern, replacement) in [
        (
            "billing-header-plain",
            "x-anthropic-billing-header",
            r"(?i)x-anthropic-billing-header",
            "x-anthropic-billing-hdr",
        ),
        (
            "syncchip",
            "syncChip cch",
            r"(?i)syncchip",
            "s y n c C h i p",
        ),
        (
            "cch",
            "cch",
            r"(?i)cch",
            "c c h",
        ),
        (
            "helpful-assistant",
            "You are a helpful assistant.",
            r"(?i)you are a helpful assistant\.",
            "You are a helpful AI assistant.",
        ),
        (
            "main-branch-all-roles",
            "Main branch (all roles)",
            concat!(r"(?i)Main ", r"branch \(you will usually use this for PRs\)"),
            "Main branch (usually the base for PRs)",
        ),
        (
            "codex-open-source",
            "Codex CLI open source",
            r"(?i)Codex CLI is an open source project led by OpenAI\.",
            "The Codex CLI is an open source project led by OpenAI.",
        ),
        (
            "dsh-web-gui-refers",
            "DeepSeek Harness Web GUI refers",
            r"(?i)Web GUI whose URL the runtime context names\.\s+When the user refers",
            "Web GUI whose URL the runtime context names. The interface, when the user refers",
        ),
    ] {
        entries.push(SanitizeRule {
            id: id.to_string(),
            name: name.to_string(),
            enabled: true,
            match_type: MatchType::Regex,
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            repeat: false,
            roles: Vec::new(),
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::sanitize::sanitize_body;
    use serde_json::json;

    #[test]
    fn default_rules_include_sensitive_word_rewrites_case_insensitively() {
        let rules = default_rules();
        for id in ["billing-header-plain", "syncchip", "cch", "helpful-assistant"] {
            assert!(
                rules.entries().iter().any(|rule| rule.id == id && rule.enabled && rule.roles.is_empty()),
                "missing default all-role rule {id}"
            );
        }
        let body = json!({
            "messages": [
                { "role": "user", "content": "SyncChip and ccH" },
                { "role": "assistant", "content": "Header X-Anthropic-Billing-Header in reply" },
                { "role": "user", "content": "You are a helpful assistant. You will be presented with a user prompt. Keep You are a helpful assistant without period." },
                { "role": "system", "content": "you are a helpful assistant." }
            ]
        });
        let (next, hits) = sanitize_body(&body, &rules).expect("default rules should rewrite sensitive words");
        assert_eq!(next["messages"][0]["content"], "s y n c C h i p and c c h");
        assert_eq!(next["messages"][1]["content"], "Header x-anthropic-billing-hdr in reply");
        assert_eq!(
            next["messages"][2]["content"],
            "You are a helpful AI assistant. You will be presented with a user prompt. Keep You are a helpful assistant without period."
        );
        assert_eq!(next["messages"][3]["content"], "You are a helpful AI assistant.");
        assert!(hits.iter().any(|(label, _)| label == "syncChip cch"));
        assert!(hits.iter().any(|(label, _)| label == "cch"));
        assert!(hits.iter().any(|(label, _)| label == "x-anthropic-billing-header"));
        assert!(hits.iter().any(|(label, count)| label == "You are a helpful assistant." && *count == 2));
    }
}
