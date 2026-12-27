//! CatPaw「假 200」账单提示的识别。
//!
//! ── 为什么要单独一层 ─────────────────────────────────────────
//! CatPaw 的固定轮次在余额不足时不返回 4xx：它回一条 HTTP 200 的 SSE，
//! 正文是一条**正常的 assistant 消息**，而这段文字是账单提示：
//!
//! ```text
//! 当前余额不足以完成本次操作。[去购买更多](https://credit.catpaw.meituan.com/#/plan)，即可继续使用全部功能。
//! ```
//!
//! 插件把它当模型输出原样下发，于是网关会把它记成一次成功回答：不给账号冷却、
//! 也不换下一家，客户端只看到一句充值广告；如果开了工具，紧接着的续接又会因为
//! 「没有工具证据」失败成 `409 catpaw_tool_continuation_missing` —— 症状是
//! 「日志里 200 成功，用户收到一句买点数的话」。
//!
//! 这里只做一件事：在**首帧交给客户端之前**认出这段文案，把它改判成余额不足
//! （402 + `insufficient_balance`），交给统一错误策略去冷却该账号、换下一家。
//! 判据要求「余额/积分不足」与 CatPaw 官方购点入口同时出现，且整条消息很短，
//! 模型在正常回答里讨论这个话题不会命中。

use serde_json::Value;

use crate::server::errors::GatewayError;

/// 首帧预检的结论。
pub(crate) enum Verdict {
    /// 已经能确定不是账单提示（真实正文、工具调用、思考内容或未知帧）。
    Other,
    /// 目前仍是账单文案的前缀；再多等一小段，别把首帧提前放行。
    Hold,
    /// 命中账单提示，附上原文（用于客户端可见文案）。
    Billing(String),
}

/// 增量累积插件下发的 Chat SSE 字节，按需给出判定。
///
/// 不能只看单个 chunk：插件按 64KiB 切片，一帧 JSON 完全可能被切开，
/// 所以缓冲整段前缀再判定；调用方的预读上限（64KiB/16 片）就是这里的上界。
#[derive(Default)]
pub(crate) struct Scan {
    raw: Vec<u8>,
    overflowing: bool,
}

impl Scan {
    const MAX_BYTES: usize = 256 * 1024;

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if self.raw.len().saturating_add(bytes.len()) > Self::MAX_BYTES {
            // 超过上界就停止累积：此时已经与「一句充值提示」无关。
            self.overflowing = true;
            return;
        }
        self.raw.extend_from_slice(bytes);
    }

    pub(crate) fn verdict(&self) -> Verdict {
        if self.overflowing {
            return Verdict::Other;
        }
        scan(&self.raw)
    }
}

/// 非流式聚合体（`chat.completion`）上的同一判断。
pub(crate) fn billing_text(body: &Value) -> Option<String> {
    let text = body.pointer("/choices/0/message/content")?.as_str()?.trim();
    is_billing(text).then(|| text.to_string())
}

/// 账单提示改判成余额不足：402 让统一错误策略落到 Balance 规则
/// （换账号 + 账号级冷却 + 顺延下一家），而不是「成功」。
pub(crate) fn billing_error(text: &str) -> GatewayError {
    GatewayError::with_status(402, format!("上游返回 402: {}", text.trim()))
        .with_code("insufficient_balance")
}

/// 文案前缀（用于「再多等一片」），不含标点与链接，避免换版本文案时判据失效。
const PREFIXES: [&str; 4] = [
    "当前余额不足以完成本次操作",
    "余额不足以完成本次操作",
    "当前积分不足以完成本次操作",
    "积分不足以完成本次操作",
];

fn scan(raw: &[u8]) -> Verdict {
    // 上游 SSE 也可能是 CRLF（`UsageSniffer` 同样按两种换行都认），
    // 而 `\r` 对文案判定没有意义：先滤掉，后面的边界与解析只按 `\n` 处理。
    let crlf_free;
    let raw = if raw.contains(&b'\r') {
        crlf_free = raw.iter().copied().filter(|byte| *byte != b'\r').collect::<Vec<u8>>();
        crlf_free.as_slice()
    } else {
        raw
    };
    // 只解析完整事件（以空行收尾）；尾部半帧留到下一片，别当成未知帧放行。
    let complete = raw.windows(2).rposition(|window| window == b"\n\n")
        .map(|index| index + 2).unwrap_or(0);
    if complete == 0 {
        return Verdict::Hold;
    }
    let Ok(body) = std::str::from_utf8(&raw[..complete]) else {
        return Verdict::Other;
    };
    let mut content = String::new();
    for event in body.split("\n\n") {
        let mut data = String::new();
        for line in event.lines() {
            if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            // 认不出的帧一律放行：这里只拦已知形态，不替其它路径做校验。
            return Verdict::Other;
        };
        if !assistant_text(&chunk, &mut content) {
            return Verdict::Other;
        }
    }
    let text = content.trim();
    if text.is_empty() {
        return Verdict::Hold;
    }
    if is_billing(text) {
        return Verdict::Billing(text.to_string());
    }
    if is_prefix(text) {
        return Verdict::Hold;
    }
    Verdict::Other
}

/// 把一帧里的助手正文追加进 `content`；返回 `false` 表示这帧已经能确定
/// 「不是单纯的文本回答」（工具调用、思考内容、错误帧或未知协议）。
fn assistant_text(chunk: &Value, content: &mut String) -> bool {
    if chunk.get("error").is_some_and(|value| !value.is_null()) {
        return false;
    }
    let choice = chunk.pointer("/choices/0");
    let Some(choice) = choice else {
        // 只带 usage 之类的收尾帧：不影响判定。
        return true;
    };
    let Some(message) = choice.get("delta").or_else(|| choice.get("message")) else {
        return true;
    };
    // 空数组（不少序列化器会带上 `tool_calls: []`）不算工具调用。
    if message.get("tool_calls").is_some_and(|value| !value.is_null()
        && value.as_array().is_none_or(|calls| !calls.is_empty()))
    {
        return false;
    }
    if message.get("reasoning_content").and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty())
    {
        return false;
    }
    match message.get("content") {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => {
            content.push_str(text);
            true
        }
        // 非字符串正文（多模态块等）不是本形态。
        Some(_) => false,
    }
}

/// 「余额/积分不足」+ CatPaw 官方购点入口，且整条消息很短。
fn is_billing(text: &str) -> bool {
    if text.chars().count() > 512 {
        return false;
    }
    let lower = text.to_lowercase();
    let balance = ["余额不足", "积分不足", "insufficient balance", "insufficient credit"]
        .iter().any(|marker| lower.contains(marker));
    let billing_entry = ["credit.catpaw.meituan.com", "去购买更多", "去充值", "top up"]
        .iter().any(|marker| lower.contains(marker));
    balance && billing_entry
}

fn is_prefix(text: &str) -> bool {
    let text = text.trim_start();
    if text.is_empty() {
        return true;
    }
    // 前缀不会长过文案头本身；超出就没必要继续等。
    if text.chars().count() > 32 {
        return false;
    }
    PREFIXES.iter().any(|notice| {
        let mut expected = notice.chars();
        text.chars().all(|ch| expected.next() == Some(ch))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE: &str = "当前余额不足以完成本次操作。[去购买更多](https://credit.catpaw.meituan.com/#/plan)，即可继续使用全部功能。";

    fn frame(text: &str) -> String {
        format!(
            "data: {}\n\n",
            serde_json::json!({"choices": [{"index": 0, "delta": {"content": text}}]})
        )
    }

    #[test]
    fn holds_until_the_notice_is_complete() {
        let mut scan = Scan::default();
        assert!(matches!(scan.verdict(), Verdict::Hold));
        for piece in ["当前", "余额不足以", "完成本次操作。[去购买更多](https://credit.catpaw.meituan.com/#/plan)，即可继续使用全部功能。"] {
            scan.push(frame(piece).as_bytes());
        }
        match scan.verdict() {
            Verdict::Billing(text) => assert_eq!(text, NOTICE),
            _ => panic!("完整的账单提示应命中"),
        }
    }

    #[test]
    fn billing_notice_split_inside_a_frame_is_still_detected() {
        let mut scan = Scan::default();
        let bytes = frame(NOTICE).into_bytes();
        let (head, tail) = bytes.split_at(bytes.len() / 2);
        scan.push(head);
        assert!(matches!(scan.verdict(), Verdict::Hold), "半帧不得抢先放行");
        scan.push(tail);
        assert!(matches!(scan.verdict(), Verdict::Billing(_)));
    }

    #[test]
    fn crlf_frames_are_detected() {
        let mut scan = Scan::default();
        let crlf = frame(NOTICE).replace("\n\n", "\r\n\r\n");
        let (head, tail) = crlf.as_bytes().split_at(crlf.len() / 2);
        scan.push(head);
        assert!(matches!(scan.verdict(), Verdict::Hold), "CRLF 半帧同样不得抢先放行");
        scan.push(tail);
        assert!(matches!(scan.verdict(), Verdict::Billing(_)));
    }

    #[test]
    fn role_only_frame_keeps_waiting() {
        let mut scan = Scan::default();
        scan.push(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n");
        assert!(matches!(scan.verdict(), Verdict::Hold));
        scan.push(frame("你好，有什么可以帮你？").as_bytes());
        assert!(matches!(scan.verdict(), Verdict::Other));
    }

    #[test]
    fn real_answers_that_discuss_balance_are_not_billing() {
        let mut scan = Scan::default();
        scan.push(frame("余额不足时，可以先在设置里查看当前额度，再决定是否充值。").as_bytes());
        assert!(matches!(scan.verdict(), Verdict::Other));
    }

    #[test]
    fn tool_calls_frame_is_never_billing() {
        let mut scan = Scan::default();
        scan.push(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\"}]}}]}\n\n");
        assert!(matches!(scan.verdict(), Verdict::Other));
    }

    #[test]
    fn empty_tool_calls_array_does_not_end_the_hold() {
        let mut scan = Scan::default();
        scan.push(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[]}}]}\n\n");
        assert!(matches!(scan.verdict(), Verdict::Hold));
        scan.push(frame(NOTICE).as_bytes());
        assert!(matches!(scan.verdict(), Verdict::Billing(_)));
    }

    #[test]
    fn usage_only_frames_do_not_end_the_hold() {
        let mut scan = Scan::default();
        scan.push(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2,\"total_tokens\":3}}\n\n");
        assert!(matches!(scan.verdict(), Verdict::Hold));
        scan.push(frame(NOTICE).as_bytes());
        assert!(matches!(scan.verdict(), Verdict::Billing(_)));
    }

    #[test]
    fn non_stream_body_uses_the_same_rule() {
        let body = serde_json::json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": NOTICE}}]});
        assert_eq!(billing_text(&body).as_deref(), Some(NOTICE));
        let normal = serde_json::json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": "好的"}}]});
        assert!(billing_text(&normal).is_none());
    }

    #[test]
    fn billing_error_is_a_balance_failure() {
        let error = billing_error(NOTICE);
        assert_eq!(error.status_code, 402);
        assert_eq!(error.code.as_deref(), Some("insufficient_balance"));
    }

    /// 改判出来的 402 必须真的落到「余额不足」规则上：换账号 + 账号级冷却，
    /// 而不是被当成普通未知错误只换一次或直接返回。
    #[test]
    fn billing_error_cools_the_account_and_switches() {
        use crate::server::config::error_policy::{CooldownScope, ErrorAction, ErrorKind, ErrorPolicySnapshot};
        use crate::server::core::providers::adapter::UpstreamErrorClass;

        let error = billing_error(NOTICE);
        let detail = serde_json::json!({"code": error.code, "message": error.message});
        let decision = crate::server::core::upstream::error_policy::decide_with(
            &ErrorPolicySnapshot::default(),
            "catpaw",
            "deepseek-v4.1-flash",
            &UpstreamErrorClass::Fatal { status: 402, message: error.message.clone(), upstream_code: None },
            402,
            &detail,
            true,
            false,
        );
        assert_eq!(decision.kind, ErrorKind::Balance);
        assert_eq!(decision.action, ErrorAction::SwitchAccount);
        assert!(decision.cooldown());
        assert_eq!(decision.scope, CooldownScope::Account);
    }
}
