//! `agy` 正文内嵌报错/重试提示行净化器与 `agy-acp.log` 实时止损监视器。
//!
//! 解决官方 `agy` 在流式对话中把重试提示、额度耗尽、503 高负载、401 登录过期、403 账号受限/需验证等
//! 直接当成普通正文输出（导致返回假 200），或在遇到 429/503/安全预检限流时静默重试两分半的问题。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use agent2api_provider_protocol as proto;
use regex::Regex;
use serde_json::json;

const MAX_LOG_POLL_BYTES: usize = 256 * 1024;
const WARN_PREFIX: &str = "⚠ ";
const ATTEMPT_PREFIX: &str = "⚠ API error (attempt ";
const RETRY_INVALID_OUTPUT: &str = "⚠ Model produced invalid output.";
const PREV_RESP_PREFIX: &str = "⚠ Your previous response ";
const QUOTA_INDIVIDUAL: &str = "⚠ Individual quota reached";
const QUOTA_THIRD_PARTY: &str = "⚠ Third-party quota reached";
const QUOTA_POOL_EXHAUSTED: &str = "⚠ Quota pool exhausted";
const BUSY_PREFIX: &str = "⚠ Our servers are experiencing high traffic right now";
const UNAUTH_PREFIX: &str = "⚠ UNAUTHENTICATED (code 401)";
const AUTH_EXPIRED: &str = "⚠ Authentication expired. Please log back in.";
const TERMINATED_LINE: &str = "⚠ Agent execution terminated due to error.";
const NETWORK_LINE: &str = "⚠ There was a network issue connecting to the server, please try again.";
const CREDITS_LOW_LINE: &str = "⚠ Your AI credits balance is too low to continue.";
const VERIFY_LINE: &str = "⚠ Verification Required";
const DISABLED_CORE: &str = "This service has been disabled in this account for violation of Terms of Service";

#[derive(Clone, Debug)]
pub(super) enum InlineError {
    Quota {
        detail: String,
        reset: Option<String>,
    },
    Overloaded(String),
    AuthStale(String),
    VerificationRequired {
        detail: String,
        link: Option<String>,
    },
    ServiceDisabled(String),
    Eligibility(String),
    ContentBlocked(String),
    Transient(String),
    Terminated(String),
    Upstream(String),
}

impl InlineError {
    pub(super) fn is_auth_stale(&self) -> bool {
        matches!(self, Self::AuthStale(_))
    }

    pub(super) fn into_wire_error(self, log_hint: Option<&str>) -> proto::WireError {
        let (status, code, message, retry_after_secs) = match self {
            Self::Quota { detail, reset } => {
                let secs = reset.as_deref().and_then(parse_reset_duration_secs);
                let lower = detail.to_ascii_lowercase();
                let msg = if lower.contains("quota pool exhausted") {
                    match reset {
                        Some(r) => format!(
                            "Antigravity 组织共享额度池已耗尽（预计 {r} 后重置），请等待重置、联系管理员开启超额或切换账号"
                        ),
                        None => "Antigravity 组织共享额度池已耗尽（未开启超额计费），请等待重置、联系管理员开启超额或切换账号".to_string(),
                    }
                } else if let Some(r) = reset {
                    format!("Antigravity 当前模型额度受限（预计 {r} 后重置），请等待重置或切换账号")
                } else if lower.contains("ai credits") {
                    "Antigravity 账号 AI Credits 余额不足，请补充或切换账号".to_string()
                } else {
                    "Antigravity 当前模型额度或请求窗口受限，请等待重置或切换账号".to_string()
                };
                (429u16, "antigravity_quota", msg, secs)
            }
            Self::Overloaded(_) => (
                503,
                "antigravity_overloaded",
                "Antigravity 上游模型当前高负载暂无余量，请重试或切换账号".to_string(),
                None,
            ),
            Self::AuthStale(_) => (
                401,
                "antigravity_credentials",
                "Antigravity 登录凭证已过期或失效，请重新登录授权".to_string(),
                None,
            ),
            Self::VerificationRequired { link, .. } => {
                let msg = match link {
                    Some(url) => format!("Antigravity 要求完成官方账号验证，请访问后重试：{url}"),
                    None => "Antigravity 要求完成官方账号验证，请在官方页面处理后重试".to_string(),
                };
                (403, "antigravity_verification_required", msg, None)
            }
            Self::ServiceDisabled(_) => (
                403,
                "antigravity_service_restricted",
                "Antigravity 已停用该账号服务，请在官方页面申诉或切换账号".to_string(),
                None,
            ),
            Self::Eligibility(detail) => {
                let lower = detail.to_ascii_lowercase();
                let msg = if lower.contains("location")
                    || lower.contains("region")
                    || lower.contains("country")
                {
                    "Google 判定当前出口地区不支持 Antigravity：请将账号代理切换到 Google 支持的地区，或关闭指向不支持地区的代理".to_string()
                } else {
                    "官方报告该账号不符合 Antigravity 使用资格，请在官方页面确认账号状态".to_string()
                };
                (403, "antigravity_eligibility", msg, None)
            }
            Self::ContentBlocked(_) => (
                400,
                "antigravity_content_blocked",
                "Antigravity 内容安全策略拒绝了本次请求".to_string(),
                None,
            ),
            Self::Transient(_) => (
                504,
                "antigravity_transient",
                "官方 Antigravity CLI 连接上游时出现网络异常，请稍后重试".to_string(),
                None,
            ),
            Self::Terminated(detail) => {
                if let Some(hint) = log_hint.filter(|s| !s.trim().is_empty()) {
                    return super::acp_proto::classify_agy_error(hint);
                }
                return super::acp_proto::classify_agy_error(&detail);
            }
            Self::Upstream(detail) => {
                return super::acp_proto::classify_agy_error(&detail);
            }
        };
        let mut meta = json!({ "status": status, "code": code });
        if let Some(secs) = retry_after_secs {
            meta["retryAfter"] = json!(secs);
        }
        proto::WireError::with_code(message, format!("provider_http:{meta}"))
    }
}

#[derive(Debug)]
pub(super) struct FilterStep {
    pub emit: String,
    pub abort: Option<InlineError>,
    pub filtered_notices: Vec<String>,
}

const MAX_LEADING_WS_HOLD_BYTES: usize = 4096;

/// 逐块处理 `agent_message_chunk` 文本，在几乎零延迟的前提下剥离 `agy` 重试垃圾行并捕获尾部错误通告。
pub(super) struct TextStreamFilter {
    at_line_start: bool,
    line_buf: String,
    skip_prev_tail: u8,
    held_terminal: Option<HeldTerminal>,
    /// 尚未吐出任何非空白正文前暂存的前导空白（防止 `\n⚠ Verification Required` 先吐 `\n` 触发假 200）。
    leading_ws_held: String,
    has_emitted_content: bool,
    pub invalid_output_seen: bool,
}

struct HeldTerminal {
    error: InlineError,
    raw_lines: String,
}

impl TextStreamFilter {
    pub(super) fn new() -> Self {
        Self {
            at_line_start: true,
            line_buf: String::new(),
            skip_prev_tail: 0,
            held_terminal: None,
            leading_ws_held: String::new(),
            has_emitted_content: false,
            invalid_output_seen: false,
        }
    }

    /// 尚未输出过真实正文时暂存纯空白，确认收到非空白正文后再连同前导空白一起释放。
    fn push_emit(&mut self, emit: &mut String, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.has_emitted_content {
            emit.push_str(text);
            return;
        }
        if text.chars().all(char::is_whitespace)
            && self.leading_ws_held.len() + text.len() <= MAX_LEADING_WS_HOLD_BYTES
        {
            self.leading_ws_held.push_str(text);
            return;
        }
        if !self.leading_ws_held.is_empty() {
            emit.push_str(&std::mem::take(&mut self.leading_ws_held));
        }
        emit.push_str(text);
        self.has_emitted_content = true;
    }

    pub(super) fn push(&mut self, chunk: &str) -> FilterStep {
        let mut emit = String::new();
        let mut filtered_notices = Vec::new();
        if chunk.is_empty() {
            return FilterStep {
                emit,
                abort: None,
                filtered_notices,
            };
        }

        let mut rest = chunk;
        while !rest.is_empty() {
            if let Some(nl) = rest.find('\n') {
                let seg = &rest[..=nl];
                rest = &rest[nl + 1..];
                if !self.line_buf.is_empty()
                    || self.at_line_start
                    || self.skip_prev_tail > 0
                    || self.held_terminal.is_some()
                {
                    self.line_buf.push_str(seg);
                    let line = std::mem::take(&mut self.line_buf);
                    self.at_line_start = true;
                    if let Some(abort) =
                        self.process_complete_line(&line, &mut emit, &mut filtered_notices)
                    {
                        if !self.has_emitted_content {
                            self.leading_ws_held.clear();
                        }
                        return FilterStep {
                            emit,
                            abort: Some(abort),
                            filtered_notices,
                        };
                    }
                } else {
                    self.push_emit(&mut emit, seg);
                    self.at_line_start = true;
                }
            } else {
                // 不含换行符的尾段
                if self.line_buf.is_empty()
                    && !self.at_line_start
                    && self.skip_prev_tail == 0
                    && self.held_terminal.is_none()
                {
                    self.push_emit(&mut emit, rest);
                    break;
                }
                self.line_buf.push_str(rest);
                self.at_line_start = false;
                if self.should_release_partial() {
                    if let Some(held) = self.held_terminal.take() {
                        self.push_emit(&mut emit, &held.raw_lines);
                    }
                    let buffered = std::mem::take(&mut self.line_buf);
                    self.push_emit(&mut emit, &buffered);
                    self.skip_prev_tail = 0;
                }
                break;
            }
        }

        FilterStep {
            emit,
            abort: None,
            filtered_notices,
        }
    }

    /// 一轮结束时调用：若末尾挂着待确认的错误通告，将其作为错误返回；否则把剩余未换行普通文本全部吐出。
    pub(super) fn finish(&mut self) -> (String, Option<InlineError>, Vec<String>) {
        let mut emit = String::new();
        let mut filtered = Vec::new();
        if !self.line_buf.is_empty() {
            let tail = std::mem::take(&mut self.line_buf);
            if let Some(abort) = self.process_complete_line(&tail, &mut emit, &mut filtered) {
                if !self.has_emitted_content {
                    self.leading_ws_held.clear();
                }
                return (emit, Some(abort), filtered);
            }
        }
        if let Some(held) = self.held_terminal.take() {
            if !self.has_emitted_content {
                self.leading_ws_held.clear();
            }
            return (emit, Some(held.error), filtered);
        }
        if !self.leading_ws_held.is_empty() {
            let ws = std::mem::take(&mut self.leading_ws_held);
            emit = format!("{ws}{emit}");
            self.has_emitted_content = true;
        }
        (emit, None, filtered)
    }

    fn should_release_partial(&self) -> bool {
        let s = self.line_buf.as_str();
        if s.is_empty() {
            return false;
        }
        if self.held_terminal.is_some() {
            return !could_be_notice_tail_prefix(s);
        }
        if self.skip_prev_tail > 0 {
            let trimmed = s.trim_start_matches('\r');
            return !("Please ".starts_with(trimmed)
                || trimmed.starts_with("Please ")
                || "Retries remaining:".starts_with(trimmed)
                || trimmed.starts_with("Retries remaining:"));
        }
        // 只在可能是 `⚠ ` 开头时才按行暂存；普通文本立刻流式透出，零延迟！
        !(WARN_PREFIX.starts_with(s) || s.starts_with(WARN_PREFIX))
    }

    fn process_complete_line(
        &mut self,
        raw_line: &str,
        emit: &mut String,
        filtered: &mut Vec<String>,
    ) -> Option<InlineError> {
        let trimmed = raw_line.trim();

        // 若正处在「疑似尾部错误通告」状态，检查后续行是否为附属空行 / 申诉验证链接 / Error ID。
        if let Some(held) = self.held_terminal.as_mut() {
            if trimmed.is_empty() || is_notice_link_line(trimmed) || is_notice_id_line(trimmed) {
                if let Some(url) = extract_https_link(trimmed) {
                    if let InlineError::VerificationRequired { link, .. } = &mut held.error {
                        if link.is_none() {
                            *link = Some(url);
                        }
                    }
                }
                held.raw_lines.push_str(raw_line);
                return None;
            }
            // 后续又出现了正常文本，说明刚才只是模型在回复中引用了错误样例，如实补发给客户端！
            let released = self.held_terminal.take().expect("some");
            self.push_emit(emit, &released.raw_lines);
        }

        // 处理 `⚠ Your previous response ...` 之后的 2 行重试提示
        if self.skip_prev_tail > 0 {
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with("Please ") || is_retries_remaining_line(trimmed) {
                self.skip_prev_tail = self.skip_prev_tail.saturating_sub(1);
                filtered.push(trimmed.to_string());
                return None;
            }
            self.skip_prev_tail = 0;
        }

        if !trimmed.starts_with(WARN_PREFIX) {
            self.push_emit(emit, raw_line);
            return None;
        }

        // 1. 瞬时重试提示行：`⚠ API error (attempt N): ...`
        if trimmed.starts_with(ATTEMPT_PREFIX) {
            filtered.push(trimmed.to_string());
            if is_refused_429(trimmed) {
                return Some(InlineError::Quota {
                    detail: trimmed.to_string(),
                    reset: extract_reset_text(trimmed),
                });
            }
            return None;
        }

        // 2. 模型输出无效自动重试标记
        if trimmed == RETRY_INVALID_OUTPUT {
            self.invalid_output_seen = true;
            filtered.push(trimmed.to_string());
            return None;
        }

        // 3. 输出截断 / 畸形工具调用三行重试提示
        if trimmed.starts_with(PREV_RESP_PREFIX) {
            self.skip_prev_tail = 2;
            filtered.push(trimmed.to_string());
            return None;
        }

        // 4. 可能是终止性上游报错通告：暂存，待回合结束时转为真正的错误；若后面还有正常文本会自动释放。
        if let Some(err) = classify_terminal_notice(trimmed) {
            self.held_terminal = Some(HeldTerminal {
                error: err,
                raw_lines: raw_line.to_string(),
            });
            return None;
        }

        self.push_emit(emit, raw_line);
        None
    }
}

fn classify_terminal_notice(line: &str) -> Option<InlineError> {
    if line.starts_with(QUOTA_INDIVIDUAL)
        || line.starts_with(QUOTA_THIRD_PARTY)
        || line.starts_with(QUOTA_POOL_EXHAUSTED)
    {
        return Some(InlineError::Quota {
            detail: line.to_string(),
            reset: extract_reset_text(line),
        });
    }
    if line.starts_with(BUSY_PREFIX) {
        return Some(InlineError::Overloaded(line.to_string()));
    }
    if line.starts_with(UNAUTH_PREFIX) || line == AUTH_EXPIRED {
        return Some(InlineError::AuthStale(line.to_string()));
    }
    if line == VERIFY_LINE {
        return Some(InlineError::VerificationRequired {
            detail: line.to_string(),
            link: None,
        });
    }
    if line.contains(DISABLED_CORE) {
        return Some(InlineError::ServiceDisabled(line.to_string()));
    }
    if line == CREDITS_LOW_LINE {
        return Some(InlineError::Quota {
            detail: line.to_string(),
            reset: None,
        });
    }
    if line == NETWORK_LINE {
        return Some(InlineError::Transient(line.to_string()));
    }
    if line == TERMINATED_LINE {
        return Some(InlineError::Terminated(line.to_string()));
    }

    static STATUS_RE: OnceLock<Regex> = OnceLock::new();
    let re = STATUS_RE
        .get_or_init(|| Regex::new(r"^⚠ ([A-Z][A-Z0-9_]*) \(code (\d{3})\): ?(.*)$").expect("valid"));
    if let Some(caps) = re.captures(line) {
        let code: u16 = caps
            .get(2)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(502);
        let detail = caps.get(3).map(|m| m.as_str()).unwrap_or(line);
        let lower = detail.to_ascii_lowercase();
        return Some(match code {
            401 => InlineError::AuthStale(line.to_string()),
            429 => InlineError::Quota {
                detail: line.to_string(),
                reset: extract_reset_text(line),
            },
            503 => InlineError::Overloaded(line.to_string()),
            403 => {
                if lower.contains("verification") || lower.contains("verify") {
                    InlineError::VerificationRequired {
                        detail: line.to_string(),
                        link: extract_https_link(line),
                    }
                } else if lower.contains("location") || lower.contains("region") || lower.contains("eligible") {
                    InlineError::Eligibility(line.to_string())
                } else {
                    InlineError::ServiceDisabled(line.to_string())
                }
            }
            400 => {
                if lower.contains("location is not supported") || lower.contains("unsupported region") {
                    InlineError::Eligibility(line.to_string())
                } else if lower.contains("safety") || lower.contains("blocked") {
                    InlineError::ContentBlocked(line.to_string())
                } else {
                    InlineError::Upstream(line.to_string())
                }
            }
            _ => InlineError::Upstream(line.to_string()),
        });
    }
    None
}

fn is_retries_remaining_line(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^Retries remaining: ?\d+\.?$").expect("valid"));
    re.is_match(line)
}

fn is_notice_link_line(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Z][A-Za-z ]{0,40}: https://\S+$").expect("valid"));
    re.is_match(line)
}

fn is_notice_id_line(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^Error ID: [\w-]+$").expect("valid"));
    re.is_match(line)
}

fn could_be_notice_tail_prefix(raw: &str) -> bool {
    let trimmed = raw.trim_start_matches(|c| c == ' ' || c == '\t' || c == '\r');
    if trimmed.is_empty() {
        return true;
    }
    if "Error ID: ".starts_with(trimmed) || trimmed.starts_with("Error ID: ") {
        return true;
    }
    let Some(first) = trimmed.chars().next() else {
        return true;
    };
    first.is_ascii_uppercase() && trimmed.len() <= 200
}

fn extract_https_link(line: &str) -> Option<String> {
    let idx = line.find("https://")?;
    let tail = &line[idx..];
    let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
    let url = tail[..end].trim_end_matches(['.', ',', ')', ']']);
    (!url.is_empty()).then(|| url.to_string())
}

pub(super) fn is_refused_429(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("code 429") && lower.contains("resource has been exhausted")
}

pub(super) fn extract_reset_text(detail: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)(?:resets in|quota will reset after)\s+((?:\d+h)?(?:\d+m)?(?:\d+(?:\.\d+)?s)?)")
            .expect("valid")
    });
    re.captures(detail)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn parse_reset_duration_secs(text: &str) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)(h|m|s)").expect("valid"));
    let mut total = 0.0f64;
    let mut matched = false;
    for cap in re.captures_iter(text) {
        let num: f64 = cap.get(1)?.as_str().parse().ok()?;
        let unit = cap.get(2)?.as_str().to_ascii_lowercase();
        matched = true;
        match unit.as_str() {
            "h" => total += num * 3600.0,
            "m" => total += num * 60.0,
            "s" => total += num,
            _ => {}
        }
    }
    if !matched || !total.is_finite() || total <= 0.0 {
        return None;
    }
    Some(total.ceil() as u64)
}

/// 实时增量监视 `agy-acp.log`，在遭遇静默重试 429 / 无容量 503 / 安全预检限流降级时立即止损。
pub(super) struct AgyLogWatcher {
    path: PathBuf,
    start_offset: u64,
    cursor: u64,
    precheck_rate_limit: Option<String>,
    line_remainder: String,
}

impl AgyLogWatcher {
    pub(super) fn start(path: PathBuf) -> Self {
        let offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            path,
            start_offset: offset,
            cursor: offset,
            precheck_rate_limit: None,
            line_remainder: String::new(),
        }
    }

    pub(super) fn poll_abort(&mut self, saw_output: bool) -> Option<InlineError> {
        let text = self.read_delta()?;
        self.line_remainder.push_str(&text);
        let mut abort = None;
        while let Some(nl) = self.line_remainder.find('\n') {
            let line = self.line_remainder[..nl].trim().to_string();
            self.line_remainder.drain(..=nl);
            if line.is_empty() {
                continue;
            }
            if let Some(err) = self.inspect_log_line(&line, saw_output) {
                abort = Some(err);
                break;
            }
        }
        abort
    }

    fn inspect_log_line(&mut self, line: &str, saw_output: bool) -> Option<InlineError> {
        // 1. `] Run: attempt N failed (...), retrying in ...` / `CallWithRetry`
        static RETRY_RE: OnceLock<Regex> = OnceLock::new();
        let retry_re = RETRY_RE.get_or_init(|| {
            Regex::new(r"\] (?:Run|CallWithRetry): attempt \d+ failed \((.+)\), retrying in ")
                .expect("valid")
        });
        if let Some(caps) = retry_re.captures(line) {
            let detail = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if is_refused_429(detail) {
                return Some(InlineError::Quota {
                    detail: detail.to_string(),
                    reset: extract_reset_text(detail),
                });
            }
            if !saw_output && detail.to_ascii_lowercase().contains("no capacity available for model") {
                return Some(InlineError::Overloaded(detail.to_string()));
            }
        }

        // 2. 安全预检（sir_flash_lite）被 429 限流并准备改交重模型复审 -> 立即止损防狂烧额度
        if let Some(idx) = line.find("Monitor sir_flash_lite FINISHED:") {
            let rest = &line[idx..];
            let lower = rest.to_ascii_lowercase();
            if lower.contains("failed:")
                && (lower.contains("code 429") || lower.contains("resource_exhausted"))
            {
                self.precheck_rate_limit = Some(rest.to_string());
            } else {
                self.precheck_rate_limit = None;
            }
        }
        if line.contains("parent sir_flash_lite failed") {
            if let Some(reason) = self.precheck_rate_limit.take() {
                return Some(InlineError::Quota {
                    reset: extract_reset_text(&reason),
                    detail: format!("Antigravity safety pre-check rate limited: {reason}"),
                });
            }
        }
        None
    }

    /// 读取本轮写入日志中的最新真实报错行，用于在遇到泛化终止文案时还原具体上游原因。
    pub(super) fn read_recent_error(&self) -> Option<String> {
        let mut file = File::open(&self.path).ok()?;
        let len = file.metadata().ok()?.len();
        if len <= self.start_offset {
            return None;
        }
        let read_from = self
            .start_offset
            .max(len.saturating_sub(MAX_LOG_POLL_BYTES as u64));
        file.seek(SeekFrom::Start(read_from)).ok()?;
        let mut buf = Vec::new();
        file.take(MAX_LOG_POLL_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        let text = String::from_utf8_lossy(&buf);
        for line in text.lines().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("agent executor error:")
                || lower.contains("blocked by content safety filters")
                || lower.contains("resource_exhausted")
                || lower.contains("quota pool exhausted")
                || lower.contains("permission_denied")
                || lower.contains("unauthenticated")
                || lower.contains("verification required")
                || lower.contains("no capacity available for model")
                || lower.contains("insufficient authentication scopes")
            {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    fn read_delta(&mut self) -> Option<String> {
        let mut file = File::open(&self.path).ok()?;
        let len = file.metadata().ok()?.len();
        if len < self.cursor {
            self.cursor = 0;
        }
        if len == self.cursor {
            return None;
        }
        file.seek(SeekFrom::Start(self.cursor)).ok()?;
        let mut buf = Vec::new();
        let read_n = file
            .take(MAX_LOG_POLL_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        if read_n == 0 {
            return None;
        }
        self.cursor = self.cursor.saturating_add(read_n as u64);
        Some(String::from_utf8_lossy(&buf).into_owned())
    }
}

pub(super) fn log_file_path(workspace: &Path) -> PathBuf {
    workspace.join("agy-acp.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_retry_banners_and_preserves_normal_text() {
        let mut f = TextStreamFilter::new();
        let s1 = f.push("Hello ");
        assert_eq!(s1.emit, "Hello ");
        assert!(s1.abort.is_none());

        let s2 = f.push("\n⚠ API error (attempt 1): transient 500\n⚠ Your previous response was cut off because it exceeded the output token limit\nPlease continue from where you left off.\nRetries remaining: 2\nWorld");
        assert_eq!(s2.emit, "\nWorld");
        assert!(s2.abort.is_none());
        assert_eq!(s2.filtered_notices.len(), 4);

        let (tail, err, _) = f.finish();
        assert!(tail.is_empty());
        assert!(err.is_none());
    }

    #[test]
    fn catches_quota_and_auth_terminal_notices() {
        let mut f = TextStreamFilter::new();
        let s = f.push("⚠ Individual quota reached. Please upgrade. Resets in 1h18m40s.\n");
        assert!(s.emit.is_empty());
        let (tail, err, _) = f.finish();
        assert!(tail.is_empty());
        match err {
            Some(InlineError::Quota { reset, .. }) => {
                assert_eq!(reset.as_deref(), Some("1h18m40s"));
                assert_eq!(parse_reset_duration_secs("1h18m40s"), Some(4720));
            }
            other => panic!("expected quota error, got {other:?}"),
        }

        let mut f2 = TextStreamFilter::new();
        let _ = f2.push("⚠ Authentication expired. Please log back in.\n");
        let (_, err2, _) = f2.finish();
        assert!(err2.is_some_and(|e| e.is_auth_stale()));
    }

    #[test]
    fn releases_quoted_warning_when_prose_continues() {
        let mut f = TextStreamFilter::new();
        let s1 = f.push("⚠ Verification Required\n");
        assert!(s1.emit.is_empty());
        let s2 = f.push("This is an example of the error banner.\n");
        assert!(s2.emit.contains("⚠ Verification Required"));
        assert!(s2.emit.contains("This is an example"));
        let (_, err, _) = f.finish();
        assert!(err.is_none());
    }

    #[test]
    fn aborts_immediately_on_bare_429_attempt() {
        let mut f = TextStreamFilter::new();
        let step = f.push("⚠ API error (attempt 1): RESOURCE_EXHAUSTED (code 429): Resource has been exhausted.\n");
        assert!(matches!(step.abort, Some(InlineError::Quota { .. })));
    }

    #[test]
    fn suppresses_leading_whitespace_before_terminal_verification_notice() {
        let mut f = TextStreamFilter::new();
        let s1 = f.push("\n");
        assert!(s1.emit.is_empty(), "前导空行不应在确认正文前抢先触发 SSE head");
        let s2 = f.push("⚠ Verification Required\n");
        assert!(s2.emit.is_empty());
        let (tail, err, _) = f.finish();
        assert!(tail.is_empty(), "终态报错时应丢弃前导空白，得到 {tail:?}");
        assert!(matches!(err, Some(InlineError::VerificationRequired { .. })));

        // 普通文本前面带前导换行时，收到真实正文后会如实补齐前导空白
        let mut normal = TextStreamFilter::new();
        let n1 = normal.push("\n  ");
        assert!(n1.emit.is_empty());
        let n2 = normal.push("Hello!");
        assert_eq!(n2.emit, "\n  Hello!");
        let (ntail, nerr, _) = normal.finish();
        assert!(ntail.is_empty());
        assert!(nerr.is_none());
    }

    #[test]
    fn catches_quota_pool_exhausted_and_releases_when_prose_continues() {
        let mut f = TextStreamFilter::new();
        let s = f.push("\n⚠ Quota pool exhausted. Contact your administrator to enable overages.\n");
        assert!(s.emit.is_empty());
        let (tail, err, _) = f.finish();
        assert!(tail.is_empty());
        match err {
            Some(e @ InlineError::Quota { .. }) => {
                let wire = e.into_wire_error(None);
                let code = wire.code.as_deref().unwrap_or("");
                assert!(code.contains("\"status\":429"), "got {code:?}");
                assert!(code.contains("antigravity_quota"), "got {code:?}");
                assert!(wire.message.contains("组织共享额度池"), "got {:?}", wire.message);
            }
            other => panic!("expected quota error, got {other:?}"),
        }

        let mut quoted = TextStreamFilter::new();
        let q1 = quoted.push("⚠ Quota pool exhausted. Contact your administrator to enable overages.\n");
        assert!(q1.emit.is_empty());
        let q2 = quoted.push("This is an example error message.\n");
        assert!(q2.emit.contains("⚠ Quota pool exhausted"));
        assert!(q2.emit.contains("This is an example error message."));
        let (_, qerr, _) = quoted.finish();
        assert!(qerr.is_none());
    }
}
