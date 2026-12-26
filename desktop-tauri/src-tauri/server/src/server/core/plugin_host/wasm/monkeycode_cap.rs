use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

use super::context::Context;

struct Work {
    cancel: CancellationToken,
}
impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(super) async fn solve(context: &Context, params: &Value) -> Result<Value, proto::WireError> {
    context.permission("crypto.monkeycode-cap.v1")?;
    if !matches!(context.shared.options.provider.as_str(), "monkeycode" | "monkeycode-intl")
        || params.as_object().is_none_or(|fields| fields.len() != 1 || !fields.contains_key("challenge"))
    {
        return Err(invalid());
    }
    let call = context.checkin_call.as_ref().ok_or_else(invalid)?;
    call.observe_context(context)?;
    let challenge = &params["challenge"];
    let count = challenge["challenge"]["c"].as_u64().filter(|value| (1..=100).contains(value)).ok_or_else(invalid)?;
    let size = challenge["challenge"]["s"].as_u64().filter(|value| (1..=64).contains(value)).ok_or_else(invalid)? as usize;
    let difficulty = challenge["challenge"]["d"].as_u64().filter(|value| (1..=4).contains(value)).ok_or_else(invalid)? as usize;
    let token = challenge["token"].as_str().filter(|value| !value.is_empty() && value.len() <= 256
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())).ok_or_else(invalid)?.to_string();
    let now = crate::server::logging::now_ms();
    let lifetime = challenge["expires"].as_i64().and_then(|expires| expires.checked_sub(now))
        .filter(|lifetime| (1..=600_000).contains(lifetime)).ok_or_else(invalid)?;
    let deadline = context.call_deadline.min(Instant::now() + Duration::from_millis(lifetime as u64))
        .min(Instant::now() + Duration::from_secs(60));
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slot = SLOTS.get_or_init(|| Arc::new(Semaphore::new(2))).clone()
        .try_acquire_owned().map_err(|_| invalid())?;
    let work = Work { cancel: context.shared.cancel.child_token() };
    let cancel = work.cancel.clone();
    let task = crate::server::core::blocking::run(move || {
        let _slot = slot;
        super::pow::solve_cap_sha256(&token, count, size, difficulty, deadline, &cancel)
            .map_err(|_| invalid())
    });
    let solutions = tokio::select! {
        biased;
        _ = context.shared.cancel.cancelled() => return Err(invalid()),
        result = tokio::time::timeout_at(deadline, task) => result.map_err(|_| invalid())?.map_err(|_| invalid())??,
    };
    call.observe_context(context)?;
    Ok(json!({ "solutions": solutions }))
}

fn invalid() -> proto::WireError {
    proto::WireError::with_code("MonkeyCode 官方计算验证无效、过期或超过本次预算，请稍后重试；没有提交签到", "monkeycode_cap_unavailable")
}
