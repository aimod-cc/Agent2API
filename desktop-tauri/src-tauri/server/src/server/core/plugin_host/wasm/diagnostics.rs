use std::sync::{Arc, Mutex};

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};

use super::{context::Context, fuel::Budget, limits::Limits};

const MAX_DETAIL_CHARS: usize = 500;

pub(super) struct Invocation {
    provider: String,
    method: String,
    module: String,
    usage_query: bool,
    started: std::time::Instant,
    state: Mutex<State>,
}

struct State {
    phase: &'static str,
    account: String,
    account_name: Option<String>,
    request: Option<String>,
    snapshot: Value,
    reason: Option<&'static str>,
}

struct Summary {
    level: &'static str,
    message: &'static str,
    outcome: &'static str,
    reason: Option<&'static str>,
    detail: Option<String>,
}

fn clean_detail(raw: &str, title: &str) -> Option<String> {
    let redacted = crate::server::core::plugin_host::redact_diagnostic(raw);
    let compact = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = compact.trim();
    if trimmed.is_empty() || trimmed == title {
        return None;
    }
    Some(trimmed.chars().take(MAX_DETAIL_CHARS).collect())
}

fn is_runtime_fault(reason: Option<&str>) -> bool {
    matches!(
        reason,
        Some(
            "fuel_window"
                | "fuel_total"
                | "stack"
                | "memory"
                | "input"
                | "table"
                | "host_memory"
                | "trap"
                | "protocol"
                | "resource"
                | "capacity"
        )
    )
}

fn summarize(usage_query: bool, captured_reason: Option<&'static str>, result: &Result<Value, proto::WireError>) -> Summary {
    let error = result.as_ref().err();
    let outcome = if error.is_some() {
        "interrupted"
    } else if result.as_ref().is_ok_and(|value| value.get("error").is_some()) {
        "provider_error"
    } else {
        "returned"
    };
    let stop_reason = error.and_then(|error| match error.code.as_deref() {
        Some("timeout") => Some("timeout"),
        Some(proto::WireError::ABORTED) => Some("cancelled"),
        Some("plugin_unavailable") => Some("unavailable"),
        Some("account_proxy_unavailable") => Some("proxy_unavailable"),
        _ => None,
    });
    let reason = stop_reason.or(captured_reason).or_else(|| {
        error.map(|error| match error.code.as_deref() {
            Some("plugin_busy") => "capacity",
            Some("plugin_resource_limit") => "resource",
            Some("plugin_request_too_large") => "input",
            Some("plugin_trap") => "trap",
            Some("plugin_protocol_error") => "protocol",
            Some("forbidden") => "forbidden",
            Some("bad_params") => "bad_params",
            Some("account_request_invalid") => "account_request_invalid",
            Some("not_found") => "not_found",
            _ => "host_error",
        })
    });
    let message = match reason {
        Some("fuel_window") => "Wasm 插件计算额度耗尽（处理窗口）",
        Some("fuel_total") => "Wasm 插件计算额度耗尽（单次总额）",
        Some("stack") => "Wasm 插件执行栈溢出",
        Some("memory") => "Wasm 插件内存超限",
        Some("input") => "Wasm 插件请求超过输入上限",
        Some("table") => "Wasm 插件表容量超限",
        Some("host_memory") => "Wasm 插件共享内存预算超限",
        Some("capacity") => "Wasm 插件并发繁忙",
        Some("resource") => "Wasm 插件资源超限",
        Some("trap") => "Wasm 插件执行异常中断",
        Some("protocol") => "Wasm 插件协议响应异常",
        Some("proxy_unavailable") => "Wasm 插件账号代理不可用",
        Some("forbidden") => "Wasm 插件调用被拒绝",
        Some("bad_params") => "Wasm 插件调用参数无效",
        Some("account_request_invalid") => "Wasm 插件账号请求参数无效",
        Some("not_found") => "Wasm 插件目标资源不存在",
        Some("timeout") => "Wasm 插件调用超时",
        Some("cancelled") => "Wasm 插件调用已取消",
        Some("unavailable") => "Wasm 插件调用已关闭",
        Some(_) => "Wasm 插件执行未完成",
        None => "Wasm 插件沙盒资源统计",
    };
    // 余额查询的结果由编排层统一记录；非沙盒/运行时硬故障（如超时、取消、账号代理不可用、准备阶段业务拦截）
    // 统一归入调试详情，不再与上层「余额查询失败」重复往重要事件刷警告。
    let level = if usage_query && error.is_some() && !is_runtime_fault(reason) {
        "debug"
    } else if matches!(reason, Some("cancelled" | "unavailable")) {
        "info"
    } else if error.is_some() {
        "warn"
    } else {
        "debug"
    };
    let detail = error.and_then(|error| clean_detail(&error.message, message));
    Summary { level, message, outcome, reason, detail }
}

impl Invocation {
    pub(super) fn new(
        provider: &str,
        method: &str,
        module: &str,
        usage_query: bool,
        account: &str,
        account_name: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            provider: provider.to_string(),
            method: method.to_string(),
            module: module.to_string(),
            usage_query,
            started: std::time::Instant::now(),
            state: Mutex::new(State {
                phase: "queued",
                account: account.to_string(),
                account_name: account_name.filter(|name| !name.trim().is_empty()),
                request: None,
                snapshot: Value::Null,
                reason: None,
            }),
        })
    }

    pub(super) fn phase(&self, phase: &'static str) {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).phase = phase;
    }

    pub(super) fn set_account(&self, account: &str, account_name: Option<String>) {
        if account.is_empty() && account_name.as_deref().is_none_or(|name| name.trim().is_empty()) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !account.is_empty() {
            state.account = account.to_string();
        }
        if let Some(name) = account_name.filter(|name| !name.trim().is_empty()) {
            state.account_name = Some(name);
        }
    }

    pub(super) fn capture(&self, budget: &Budget, remaining: Option<u64>, context: &Context,
        limits: &Limits, input_bytes: usize, reason: Option<&'static str>) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !context.account.is_empty() {
            state.account = context.account.clone();
            if state.account_name.is_none() {
                state.account_name = context.shared.callbacks.account_name(&context.account);
            }
        }
        state.request = context.conversation.as_ref().map(|call| call.request_id().to_string());
        let mut snapshot = budget.snapshot(remaining);
        snapshot["inputBytes"] = json!(input_bytes);
        snapshot["upstreamPayloadBytes"] = json!(context.progress.upstream_bytes());
        snapshot["outputBytes"] = json!(context.progress.output_bytes());
        snapshot["hostCalls"] = json!(context.calls);
        snapshot["memoryBytes"] = json!(limits.linear_bytes);
        let large_payload_call = self.method == proto::methods::gateway::CONVERSATION
            || matches!(self.method.as_str(), "images.generate" | "images.edit");
        snapshot["memoryLimitBytes"] = json!(
            context.shared.options.effective_memory_mib(large_payload_call, input_bytes) * 1024 * 1024
        );
        snapshot["tableBytes"] = json!(limits.table_bytes);
        snapshot["stackLimitBytes"] = json!(super::compilation::MAX_WASM_STACK_BYTES);
        state.snapshot = snapshot;
        if let Some(reason) = reason { state.reason = Some(reason); }
    }

    pub(super) fn finish(&self, result: &Result<Value, proto::WireError>) {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let error = result.as_ref().err();
        let summary = summarize(self.usage_query, state.reason, result);
        let mut data = serde_json::Map::new();
        data.insert("provider".into(), json!(self.provider));
        data.insert("providerLabel".into(), json!(crate::server::core::providers::label_of(&self.provider)));
        data.insert("action".into(), json!(self.method));
        data.insert("moduleDigest".into(), json!(self.module));
        data.insert("account".into(), json!(state.account));
        if let Some(name) = state.account_name.as_deref() {
            data.insert("accountName".into(), json!(name));
        }
        data.insert("requestId".into(), json!(state.request));
        data.insert("phase".into(), json!(state.phase));
        data.insert("outcome".into(), json!(summary.outcome));
        data.insert("reason".into(), json!(summary.reason));
        data.insert("code".into(), json!(error.and_then(|error| error.code.as_deref())));
        if let Some(detail) = summary.detail {
            data.insert("detail".into(), json!(detail));
        }
        data.insert("durationMs".into(), json!(self.started.elapsed().as_millis() as u64));
        data.insert("compute".into(), state.snapshot.clone());
        drop(state);
        crate::server::logging::log_event(summary.level, "plugin", summary.message, Some(Value::Object(data)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_query_proxy_failure_is_debug_with_specific_reason_and_detail() {
        let err = Err(proto::WireError::with_code(
            "账号代理不可用：EasyClash 未启用混合端口",
            "account_proxy_unavailable",
        ));
        let summary = summarize(true, None, &err);
        assert_eq!(summary.level, "debug");
        assert_eq!(summary.reason, Some("proxy_unavailable"));
        assert_eq!(summary.message, "Wasm 插件账号代理不可用");
        assert_eq!(
            summary.detail.as_deref(),
            Some("账号代理不可用：EasyClash 未启用混合端口")
        );
    }

    #[test]
    fn non_usage_proxy_failure_stays_warn_with_detail() {
        let err = Err(proto::WireError::with_code(
            "账号代理不可用：该代理已禁用",
            "account_proxy_unavailable",
        ));
        let summary = summarize(false, None, &err);
        assert_eq!(summary.level, "warn");
        assert_eq!(summary.reason, Some("proxy_unavailable"));
        assert_eq!(summary.message, "Wasm 插件账号代理不可用");
        assert_eq!(summary.detail.as_deref(), Some("账号代理不可用：该代理已禁用"));
    }

    #[test]
    fn usage_query_sandbox_fault_remains_warn() {
        let err = Err(proto::WireError::with_code("Wasm 插件内存超限", "plugin_resource_limit"));
        let summary = summarize(true, Some("memory"), &err);
        assert_eq!(summary.level, "warn");
        assert_eq!(summary.reason, Some("memory"));
        assert_eq!(summary.message, "Wasm 插件内存超限");
        assert_eq!(summary.detail, None);
    }
}
