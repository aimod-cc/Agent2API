//! 官方 CLI 系统提示词的**现场渲染**（v2 车道的 body 门）。
//!
//! ── 为什么必须每请求重写 ──────────────────────────────────────
//! 免费档校验请求体是否「本请求的现场渲染」：同一个出口、同一套 Bun 传输、
//! 同样新 mint 的 session，只要 prompt 里的日期停在抓包当天，就回与配额同形
//! 的 429。判别项是 `Today's date:`（同段还含模型名与工作区路径），措辞本身
//! 不校验。
//!
//! 因此资产（`assets/opencode_prompt_v2.txt`，官方 2.4.3 客户端抓包）只是
//! **结构模板**：每次请求经 [`render_prompt`] 重写
//! `You are powered by the model named …` 与 `Today's date: …` 两个易变字段；
//! 工作区路径统一改写为中性目录（网关同时服务多个客户端，真实路径既无意义
//! 又可能被上游当成重放信号）。**严禁原样冻结发送或手工简化模板**。
//!
//! 注入形态与 Go 链路一致（`injectChatPrompt`）：把客户端的所有
//! system/developer 消息折叠成一条 system，排在改写后的官方 prompt 之后；
//! 客户端自己的指令保留内容与顺序。已带 marker 的请求体原样放过（避免网关
//! 之间互转时重复注入）。
//!
//! 权威：oc2api `internal/gateway/opencode_prompt.go` 与
//! `docs/PROTOCOL_FACTS.md` §5。

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

/// 抓包的官方提示词正文（2.4.3 客户端，结构模板，永不原样发送）
pub const PROMPT_TEMPLATE: &str = include_str!("assets/opencode_prompt_v2.txt");

/// `<env>` 块模板：官方客户端把它拼在正文之后，五个字段全部现场渲染。
pub const ENV_TEMPLATE: &str = include_str!("assets/opencode_env_v2.txt");

/// 识别「已带官方 prompt」的 marker（前缀片段）。命中即跳过注入。
pub const PROMPT_MARKER: &str = "You are powered by the model named";

/// 网关统一使用的中性工作区（不泄露、也不暗示真实目录）
pub const NEUTRAL_WORKSPACE: &str = "/workspace/opencode";

/// 资产行尾归一化：`core.autocrlf=true` 的 Windows 工作区会把 `include_str!`
/// 的文本在检出时变成 CRLF，而官方客户端的请求体是 LF。prompt 是要与抓包
/// 结构逐段对齐的模板，行尾不一致属于无谓的偏离，统一收敛成 LF。
fn normalize_lf(text: &str) -> String {
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// 客户端 `Date.prototype.toDateString()` 的形态，用 UTC。
pub fn prompt_date(now: DateTime<Utc>) -> String {
    now.format("%a %b %d %Y").to_string()
}

/// 现场渲染 `<env>` 块：模型名（别名映射后的上游裸 ID）与当天日期。
///
/// 模板里保留客户端的 `opencode/<id>` 拼写（官方客户端如此）；工作区中性化，
/// git 与平台一律 unknown —— 网关不替客户端编造宿主环境。
pub fn render_env(model: &str, now: DateTime<Utc>) -> String {
    normalize_lf(ENV_TEMPLATE)
        .replace("{{MODEL}}", model)
        .replace("{{DATE}}", &prompt_date(now))
}

/// 现场渲染完整系统提示词：官方正文 + `<env>` 块。
pub fn render_prompt(model: &str, now: DateTime<Utc>) -> String {
    format!(
        "{}\n{}",
        normalize_lf(PROMPT_TEMPLATE).trim_end(),
        render_env(model, now)
    )
}

/// 请求体里 system/developer 消息的文本片段（字符串或内容块数组）。
fn text_fragments(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items
            .iter()
            .flat_map(|item| match item {
                Value::String(text) => vec![text.clone()],
                other => other
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .into_iter()
                    .collect(),
            })
            .collect(),
        other => other
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect(),
    }
}

/// 这个 system 值是否已经携带官方 prompt。
pub fn carries_prompt(value: &Value) -> bool {
    text_fragments(value)
        .iter()
        .any(|part| part.contains(PROMPT_MARKER))
}

/// 注入官方 prompt：把 system/developer 折叠成一条 system 放最前。
///
/// 返回是否改动了请求体。已带 marker 的请求体不动（返回 false）。
pub fn inject_chat_prompt(body: &mut Value, model: &str, now: DateTime<Utc>) -> bool {
    let Some(object) = body.as_object_mut() else { return false };
    let Some(messages) = object.get("messages").and_then(Value::as_array) else {
        return false;
    };
    let mut kept: Vec<Value> = Vec::with_capacity(messages.len() + 1);
    let mut instructions: Vec<String> = Vec::new();
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "system" && role != "developer" {
            kept.push(message.clone());
            continue;
        }
        let content = message.get("content").cloned().unwrap_or(Value::Null);
        if carries_prompt(&content) {
            return false;
        }
        for part in text_fragments(&content) {
            let part = part.trim();
            if !part.is_empty() {
                instructions.push(part.to_string());
            }
        }
    }
    let mut system = render_prompt(model, now);
    if !instructions.is_empty() {
        system.push('\n');
        system.push_str(&instructions.join("\n"));
    }
    kept.insert(0, json!({ "role": "system", "content": system }));
    object.insert("messages".to_string(), Value::Array(kept));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, 10, 30, 0).unwrap()
    }

    #[test]
    fn template_carries_volatile_fields() {
        // 正文是官方 2.4.3 抓包（含 opencode 身份段）；易变字段在 env 块模板里
        assert!(PROMPT_TEMPLATE.contains("You are opencode, an interactive CLI tool"));
        assert!(ENV_TEMPLATE.contains("{{MODEL}}"));
        assert!(ENV_TEMPLATE.contains("{{DATE}}"));
        assert!(ENV_TEMPLATE.contains("Today's date:"));
    }

    #[test]
    fn render_rewrites_model_and_date() {
        let rendered = render_prompt("big-pickle", now());
        assert!(rendered.contains("You are powered by the model named big-pickle"));
        assert!(rendered.contains("The exact model ID is opencode/big-pickle"));
        assert!(rendered.contains("Today's date: Mon Dec 14 2026"));
        assert!(!rendered.contains("Working directory: D:\\"), "host path leaked");
        assert!(rendered.contains(NEUTRAL_WORKSPACE));
    }

    #[test]
    fn render_changes_date_next_day() {
        let tomorrow = Utc.with_ymd_and_hms(2026, 12, 15, 0, 1, 0).unwrap();
        assert_ne!(render_prompt("big-pickle", now()), render_prompt("big-pickle", tomorrow));
    }

    #[test]
    fn inject_folds_system_messages_after_prompt() {
        let mut body = json!({
            "model": "big-pickle",
            "messages": [
                {"role": "system", "content": "client rules"},
                {"role": "developer", "content": [{"type": "text", "text": "more rules"}]},
                {"role": "user", "content": "hi"}
            ]
        });
        assert!(inject_chat_prompt(&mut body, "big-pickle", now()));
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2, "system folded into one + user");
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("opencode/big-pickle"));
        assert!(system.contains("client rules"));
        assert!(system.contains("more rules"));
        assert_eq!(messages[1]["role"], "user");
    }

    #[test]
    fn inject_is_idempotent_with_marker() {
        let mut body = json!({
            "messages": [{"role": "system", "content": "You are powered by the model named x"}]
        });
        assert!(!inject_chat_prompt(&mut body, "big-pickle", now()));
    }
}
