use serde_json::Value;

use super::{truncate_chars, LogPhase, RequestTelemetry, TelemetrySnapshot};

pub const MAX_ATTEMPT_DETAILS: usize = 24;
pub const MAX_ATTEMPT_ERROR_CHARS: usize = 200;
pub const MAX_ATTEMPT_ACCOUNT_CHARS: usize = 60;
pub const MAX_ATTEMPT_RETRY_REASON_CHARS: usize = 120;
pub const MAX_ATTEMPT_NOTICE_CHARS: usize = 200;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AttemptDetail {
    pub provider: String,
    #[serde(default)]
    pub account: String,
    #[serde(rename = "accountId", default)]
    pub account_id: String,
    #[serde(rename = "candidateId", default)]
    pub candidate_id: String,
    #[serde(rename = "memberId", default)]
    pub member_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub reason: String,
    #[serde(rename = "stickyHit", default)]
    pub sticky_hit: bool,
    #[serde(rename = "startedAt", default)]
    pub started_at: Option<i64>,
    /// 响应头或会话式转发接收结果，不代表流式响应已经结束。
    #[serde(rename = "responseAt", default)]
    pub response_at: Option<i64>,
    #[serde(rename = "finishedAt", default)]
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub status: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub retries: Vec<RetryEvent>,
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(rename = "bodyBytes", default)]
    pub body_bytes: Option<i64>,
    #[serde(rename = "errorPolicy", default, skip_serializing_if = "Option::is_none")]
    pub error_policy: Option<Value>,
    #[serde(rename = "parallelBatch", default, skip_serializing_if = "Option::is_none")]
    pub parallel_batch: Option<String>,
    #[serde(rename = "parallelOutcome", default, skip_serializing_if = "Option::is_none")]
    pub parallel_outcome: Option<String>,
    #[serde(rename = "proxyMode", default, skip_serializing_if = "Option::is_none")]
    pub proxy_mode: Option<String>,
    #[serde(rename = "proxyLabel", default, skip_serializing_if = "Option::is_none")]
    pub proxy_label: Option<String>,
    #[serde(rename = "proxyAddr", default, skip_serializing_if = "Option::is_none")]
    pub proxy_addr: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RetryEvent {
    pub reason: String,
    #[serde(default)]
    pub status: Option<i64>,
    #[serde(rename = "delayMs", default)]
    pub delay_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl TelemetrySnapshot {
    pub(super) fn current_attempt_mut(&mut self) -> Option<&mut AttemptDetail> {
        if self.attempts > MAX_ATTEMPT_DETAILS as i64 { return None; }
        self.attempts_detail.last_mut()
    }

    pub fn finish_trace(&mut self, finished_at: i64, error: Option<&str>) {
        // 若请求仍在本地排队中被客户端断开或手动终止，收尾前补全已排队耗时到 route 快照。
        if let Some(started) = self.local_queue_started_at.take() {
            let waited_ms = (finished_at - started).max(0) as u64;
            let outcome = if error.is_some_and(|text| text.contains("手动终止")) {
                "cancelled"
            } else {
                "disconnected"
            };
            let mut route = self.route.take().unwrap_or_else(|| serde_json::json!({}));
            if let Some(obj) = route.as_object_mut() {
                let prev = obj.get("localQueueWaitMs").and_then(Value::as_u64).unwrap_or(0);
                let total = prev.saturating_add(waited_ms);
                if total > 0 {
                    obj.insert("localQueueWaitMs".into(), Value::from(total));
                }
                if let Some(reason) = self.local_queue_reason.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("localQueueReason".into(), Value::String(reason.to_string()));
                }
                obj.insert("localQueueOutcome".into(), Value::String(outcome.to_string()));
            }
            self.route = Some(route);
        }
        let Some(last) = self.current_attempt_mut() else { return };
        if last.finished_at.is_none() {
            last.finished_at = Some(finished_at.max(last.started_at.unwrap_or(finished_at)));
        }
        if let Some(error) = error.filter(|text| !text.is_empty()) {
            if last.error.is_none() {
                last.error = Some(truncate_chars(error, MAX_ATTEMPT_ERROR_CHARS));
            }
        }
    }
}

impl RequestTelemetry {
    /// 写入这次请求的选路快照。
    ///
    /// 有些键**不属于选路**，但同住这份快照：图片兼容（`visionCompatibility`）
    /// 与特殊请求路由的改写记录（`compactRoute` / `titleRoute`）。它们在选路
    /// 之前就已确定，而选路会在每轮重试时整份覆盖 —— 不在这里搬过去，
    /// 回放页就只剩最后一次的选路结果，看不到「这条请求被改写过模型」。
    const PRESERVED: &'static [&'static str] = &[
        "visionCompatibility", "compactRoute", "titleRoute", "errorPolicyConfig",
        "parallel", "serviceTier", "localQueueWaitMs", "localQueueReason", "localQueueOutcome",
    ];

    pub fn set_route_decision(&self, mut decision: Value) {
        let mut guard = self.lock();
        let carried: Vec<(&'static str, Value)> = Self::PRESERVED.iter()
            .filter_map(|key| guard.route.as_ref().and_then(|route| route.get(*key)).map(|value| (*key, value.clone())))
            .collect();
        if !carried.is_empty() {
            if let Some(object) = decision.as_object_mut() {
                for (key, value) in carried {
                    if matches!(key, "localQueueWaitMs" | "localQueueReason" | "localQueueOutcome")
                        && object.contains_key(key)
                    {
                        continue;
                    }
                    object.insert(key.into(), value);
                }
            }
        }
        if guard.route.as_ref() == Some(&decision) { return; }
        guard.route = Some(decision);
        guard.route_revision = guard.route_revision.wrapping_add(1);
        self.flush_live(&guard);
    }

    pub fn route_decision(&self) -> Option<Value> {
        self.lock().route.clone()
    }

    pub fn note_error_policy(&self, policy: Value) {
        let mut guard = self.lock();
        if let Some(last) = guard.current_attempt_mut() {
            let mut next = last.error_policy.take().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
            if let (Some(object), Some(patch)) = (next.as_object_mut(), policy.as_object()) {
                for (key, value) in patch { object.insert(key.clone(), value.clone()); }
            }
            last.error_policy = Some(next);
        }
        self.flush_live(&guard);
    }

    pub fn note_attempt_response(&self) {
        let mut guard = self.lock();
        let Some(last) = guard.current_attempt_mut() else { return };
        if last.response_at.is_none() {
            last.response_at = Some(crate::server::logging::now_ms());
            self.flush_live(&guard);
        }
    }

    pub fn note_attempt_started(&self, provider: &str, account: &str) {
        let mut guard = self.lock();
        if guard.attempts_detail.len() >= MAX_ATTEMPT_DETAILS { return; }
        let account_id = guard.account_id.clone();
        let candidate_id = guard.route.as_ref().and_then(|route| route.get("pickedCandidate")).and_then(Value::as_str).unwrap_or(&account_id).to_string();
        let member_id = crate::server::core::routing_groups::member_key(&candidate_id).unwrap_or("").to_string();
        let reason = guard.route.as_ref()
            .and_then(|route| route.get("ordered")).and_then(Value::as_array)
            .and_then(|entries| entries.iter().find(|entry| entry.get("candidateId").and_then(Value::as_str).unwrap_or_else(|| entry.get("id").and_then(Value::as_str).unwrap_or("")) == candidate_id))
            .and_then(|entry| entry.get("reason")).and_then(Value::as_str).unwrap_or("");
        let reason = truncate_chars(reason, MAX_ATTEMPT_NOTICE_CHARS);
        let sticky_hit = guard.route.as_ref().and_then(|route| route.get("stickyHit")).and_then(Value::as_bool).unwrap_or(false);
        let pending_notice = self.take_pending_queue_notice().map(|text| truncate_chars(&text, MAX_ATTEMPT_NOTICE_CHARS));
        guard.attempts_detail.push(AttemptDetail {
            provider: provider.to_string(), account: truncate_chars(account, MAX_ATTEMPT_ACCOUNT_CHARS),
            account_id, candidate_id, member_id, model: String::new(), reasoning: String::new(), reason, sticky_hit,
            started_at: Some(crate::server::logging::now_ms()), response_at: None, finished_at: None,
            status: None, error: None, retries: Vec::new(), notice: pending_notice, body_bytes: None, error_policy: None,
            parallel_batch: None, parallel_outcome: None,
            proxy_mode: None, proxy_label: None, proxy_addr: None,
        });
        self.enter_phase(&mut guard, LogPhase::Waiting);
        self.flush_live(&guard);
    }

    pub fn note_attempt_proxy(
        &self,
        proxy: Option<&crate::server::core::proxies::ResolvedProxy>,
        system_proxy: bool,
    ) {
        let mut guard = self.lock();
        let Some(last) = guard.current_attempt_mut() else { return };
        match proxy {
            None => {
                last.proxy_mode = Some(if system_proxy { "system" } else { "direct" }.to_string());
                last.proxy_label = None;
                last.proxy_addr = None;
            }
            Some(resolved) => {
                let mode = match resolved.source.as_str() {
                    "global" | "system" => "global",
                    _ => "account",
                };
                last.proxy_mode = Some(mode.to_string());
                let label = resolved.label.trim();
                last.proxy_label = (!label.is_empty()).then(|| truncate_chars(label, MAX_ATTEMPT_ACCOUNT_CHARS));
                let host = resolved.host.trim();
                if !host.is_empty() {
                    let proto = if resolved.protocol.trim().is_empty() { "http" } else { resolved.protocol.trim() };
                    let addr = match resolved.port {
                        Some(port) => format!("{proto}://{host}:{port}"),
                        None => format!("{proto}://{host}"),
                    };
                    last.proxy_addr = Some(truncate_chars(&addr, MAX_ATTEMPT_NOTICE_CHARS));
                } else {
                    last.proxy_addr = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RequestTelemetry;

    #[test]
    fn note_attempt_proxy_distinguishes_system_proxy_and_direct() {
        let telemetry = RequestTelemetry::new();
        telemetry.note_attempt(Some("acc-1"), "account-1", "workbuddy-intl");
        telemetry.note_attempt_started("workbuddy-intl", "account-1");
        telemetry.note_attempt_proxy(None, true);
        let first = telemetry.snapshot().attempts_detail.pop().expect("first attempt");
        assert_eq!(first.proxy_mode.as_deref(), Some("system"));
        assert!(first.proxy_label.is_none());
        assert!(first.proxy_addr.is_none());

        telemetry.note_attempt(Some("acc-2"), "account-2", "workbuddy-intl");
        telemetry.note_attempt_started("workbuddy-intl", "account-2");
        telemetry.note_attempt_proxy(None, false);
        let second = telemetry.snapshot().attempts_detail.pop().expect("second attempt");
        assert_eq!(second.proxy_mode.as_deref(), Some("direct"));
        assert!(second.proxy_label.is_none());
        assert!(second.proxy_addr.is_none());
    }
}
