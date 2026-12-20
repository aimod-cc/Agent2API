//! 定时任务类插件的受控人机验证通道（支持阿里云 V2/V3、极验、阿里号码认证 / 极验 4 代）。
//! 任务运行中通过 `ctx.captcha.solve(...)` 挂起等待，桌面端 / 网页端 / 移动端认领并弹出官方验证组件，
//! 验证结果一次性回传并立刻销毁租约；任务停止或超时自动清理，不持久化任何验证凭据。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{oneshot, Notify};
use tokio::time::Instant;

use crate::server::core::login::sms::{
    check_alicom4_response, valid_alicom4_captcha_id, valid_aliyun_config,
};
use crate::server::logging;

const MAX_PENDING: usize = 32;
const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MIN_TIMEOUT_MS: u64 = 5_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const ACTIVE_POLL_INTERVAL_MS: u64 = 2_500;
const IDLE_POLL_INTERVAL_MS: u64 = 20_000;

#[derive(Clone, Debug)]
enum CaptchaSpec {
    Aliyun {
        protocol: String,
        prefix: String,
        scene_id: String,
        region: String,
    },
    Geetest {
        gt: String,
        challenge: String,
        success: bool,
        new_captcha: bool,
    },
    Alicom4 {
        captcha_id: String,
    },
}

impl CaptchaSpec {
    fn engine(&self) -> &'static str {
        match self {
            Self::Aliyun { .. } => "aliyun",
            Self::Geetest { .. } => "geetest",
            Self::Alicom4 { .. } => "alicom4",
        }
    }

    fn config_json(&self) -> Value {
        match self {
            Self::Aliyun { protocol, prefix, scene_id, region } => json!({
                "engine": "aliyun",
                "protocol": protocol,
                "prefix": prefix,
                "sceneId": scene_id,
                "region": region,
            }),
            Self::Geetest { gt, challenge, success, new_captcha } => json!({
                "engine": "geetest",
                "gt": gt,
                "challenge": challenge,
                "success": success,
                "new_captcha": new_captcha,
            }),
            Self::Alicom4 { captcha_id } => json!({
                "engine": "alicom4",
                "captchaId": captcha_id,
            }),
        }
    }

    fn parse(payload: &Value) -> Result<Self, String> {
        let engine = payload["engine"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match engine.as_str() {
            "aliyun" => {
                let protocol = payload
                    .get("protocol")
                    .and_then(Value::as_str)
                    .unwrap_or("v2")
                    .to_string();
                let prefix = payload["prefix"].as_str().unwrap_or("").to_string();
                let scene_id = payload["sceneId"].as_str().unwrap_or("").to_string();
                let region = payload["region"].as_str().unwrap_or("cn").to_string();
                if !valid_aliyun_config(Some(protocol.as_str()), &prefix, &scene_id, &region) {
                    return Err("阿里云人机验证参数无效（需要有效的 prefix、sceneId、region 及 v2/v3 协议）".into());
                }
                Ok(Self::Aliyun { protocol, prefix, scene_id, region })
            }
            "geetest" => {
                let gt = payload["gt"].as_str().unwrap_or("").to_string();
                let challenge = payload["challenge"].as_str().unwrap_or("").to_string();
                let success = payload.get("success").and_then(Value::as_bool).unwrap_or(true);
                let new_captcha = payload.get("new_captcha").and_then(Value::as_bool).unwrap_or(true);
                if gt.is_empty() || gt.len() > 128 || challenge.is_empty() || challenge.len() > 256
                    || gt.chars().any(char::is_control) || challenge.chars().any(char::is_control)
                {
                    return Err("极验人机验证参数无效（需要有效的 gt 与 challenge）".into());
                }
                Ok(Self::Geetest { gt, challenge, success, new_captcha })
            }
            "alicom4" => {
                let captcha_id = payload["captchaId"].as_str().unwrap_or("").to_string();
                if !valid_alicom4_captcha_id(&captcha_id) {
                    return Err("极验 4 代 / 阿里号码认证参数无效（需要有效的 captchaId）".into());
                }
                Ok(Self::Alicom4 { captcha_id })
            }
            _ => Err("不支持的人机验证引擎，仅支持 aliyun、geetest 或 alicom4".into()),
        }
    }

    fn verify_result(&self, value: &Value) -> Result<Value, String> {
        match self {
            Self::Aliyun { .. } => {
                let param = value
                    .get("param")
                    .and_then(Value::as_str)
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 32 * 1024
                            && *s == s.trim()
                            && !s.chars().any(char::is_control)
                    })
                    .ok_or_else(|| "阿里云人机验证结果缺少有效凭据".to_string())?;
                Ok(json!({
                    "ok": true,
                    "engine": "aliyun",
                    "param": param,
                }))
            }
            Self::Geetest { challenge, .. } => {
                let ch = value["geetest_challenge"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 512 && s.starts_with(challenge))
                    .ok_or_else(|| "极验人机验证结果不匹配".to_string())?;
                let validate = value["geetest_validate"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
                    .ok_or_else(|| "极验人机验证结果不完整".to_string())?;
                let seccode = value["geetest_seccode"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
                    .ok_or_else(|| "极验人机验证结果不完整".to_string())?;
                Ok(json!({
                    "ok": true,
                    "engine": "geetest",
                    "geetest_challenge": ch,
                    "geetest_validate": validate,
                    "geetest_seccode": seccode,
                }))
            }
            Self::Alicom4 { .. } => {
                if !check_alicom4_response(value) {
                    return Err("极验 4 代 / 阿里号码认证结果无效".into());
                }
                Ok(json!({
                    "ok": true,
                    "engine": "alicom4",
                    "lot_number": value["lot_number"],
                    "captcha_output": value["captcha_output"],
                    "pass_token": value["pass_token"],
                    "gen_time": value["gen_time"],
                }))
            }
        }
    }
}

struct PendingEntry {
    request_id: String,
    plugin_id: String,
    plugin_name: String,
    job_id: String,
    job_name: String,
    title: String,
    spec: CaptchaSpec,
    client_id: Option<String>,
    expires_at: i64,
    deadline: Instant,
    tx: Option<oneshot::Sender<Result<Value, String>>>,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<String, PendingEntry>,
}

impl Registry {
    fn prune(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| now >= entry.deadline || entry.tx.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(mut entry) = self.entries.remove(&id) {
                if let Some(tx) = entry.tx.take() {
                    let _ = tx.send(Err("人机验证超时，请保持桌面端或网页端打开后再试".into()));
                }
            }
        }
    }
}

fn registry() -> &'static Mutex<Registry> {
    static TABLE: OnceLock<Mutex<Registry>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(Registry::default()))
}

fn new_request_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| "无法生成人机验证请求标识".to_string())?;
    Ok(format!(
        "tcap_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

struct CleanupGuard(String);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if let Ok(mut reg) = registry().lock() {
            reg.entries.remove(&self.0);
        }
    }
}

pub async fn solve(
    plugin_id: &str,
    plugin_name: &str,
    job_id: &str,
    job_name: &str,
    payload: Value,
    max_remaining_ms: u64,
    abort: &Arc<AtomicBool>,
    abort_notify: &Arc<Notify>,
) -> Result<Value, String> {
    if abort.load(Ordering::SeqCst) {
        return Err("任务已停止".into());
    }
    let spec = CaptchaSpec::parse(&payload)?;
    let title: String = payload
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect())
        .unwrap_or_else(|| format!("{plugin_name} 人机验证"));
    let requested_ms = payload
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    let wait_ms = requested_ms.min(max_remaining_ms.max(MIN_TIMEOUT_MS));
    let request_id = new_request_id()?;
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let expires_at = logging::now_ms().saturating_add(wait_ms as i64);
    let (tx, rx) = oneshot::channel();

    {
        let mut reg = registry().lock().map_err(|_| "人机验证通道暂不可用".to_string())?;
        reg.prune();
        if reg.entries.len() >= MAX_PENDING {
            return Err("当前等待中的人机验证过多，请稍后再试".into());
        }
        if !job_id.is_empty() && reg.entries.values().any(|entry| entry.job_id == job_id) {
            return Err("当前任务已有进行中的人机验证，请先完成或取消".into());
        }
        reg.entries.insert(
            request_id.clone(),
            PendingEntry {
                request_id: request_id.clone(),
                plugin_id: plugin_id.to_string(),
                plugin_name: plugin_name.to_string(),
                job_id: job_id.to_string(),
                job_name: job_name.to_string(),
                title,
                spec,
                client_id: None,
                expires_at,
                deadline,
                tx: Some(tx),
            },
        );
    }

    let _guard = CleanupGuard(request_id);
    tokio::select! {
        biased;
        _ = abort_notify.notified() => Err("任务已停止".into()),
        result = rx => match result {
            Ok(outcome) => outcome,
            Err(_) => Err("人机验证已中断".into()),
        },
        _ = tokio::time::sleep_until(deadline) => {
            Err("人机验证超时，请保持桌面端或网页端打开后再试".into())
        }
    }
}

fn valid_client_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

pub fn poll(client_id: &str, ready: bool) -> Result<Value, String> {
    if !valid_client_id(client_id) {
        return Err("无效的客户端标识".into());
    }
    let mut reg = registry().lock().map_err(|_| "人机验证通道暂不可用".to_string())?;
    reg.prune();
    let now = Instant::now();
    let owned_id = reg
        .entries
        .iter()
        .find(|(_, entry)| entry.client_id.as_deref() == Some(client_id) && now < entry.deadline)
        .map(|(id, _)| id.clone());
    let target_id = match owned_id {
        Some(id) => Some(id),
        None if ready => reg
            .entries
            .iter()
            .filter(|(_, entry)| entry.client_id.is_none() && now < entry.deadline)
            .min_by_key(|(_, entry)| entry.expires_at)
            .map(|(id, _)| id.clone()),
        None => None,
    };
    let poll_interval_ms = if !reg.entries.is_empty() || super::scheduler::has_running_jobs() {
        ACTIVE_POLL_INTERVAL_MS
    } else {
        IDLE_POLL_INTERVAL_MS
    };
    let Some(id) = target_id else {
        return Ok(json!({ "active": false, "task": null, "pollIntervalMs": poll_interval_ms }));
    };
    let entry = reg.entries.get_mut(&id).ok_or_else(|| "验证任务已结束".to_string())?;
    if entry.client_id.is_none() {
        entry.client_id = Some(client_id.to_string());
    }
    let remaining_ms = entry.deadline.saturating_duration_since(now).as_millis() as u64;
    Ok(json!({
        "active": true,
        "pollIntervalMs": ACTIVE_POLL_INTERVAL_MS,
        "task": {
            "requestId": entry.request_id,
            "pluginId": entry.plugin_id,
            "pluginName": entry.plugin_name,
            "jobId": entry.job_id,
            "jobName": entry.job_name,
            "title": entry.title,
            "engine": entry.spec.engine(),
            "config": entry.spec.config_json(),
            "expiresAt": entry.expires_at,
            "remainingMs": remaining_ms,
        }
    }))
}

pub fn complete(
    client_id: &str,
    request_id: &str,
    status: &str,
    result: &Value,
) -> Result<Value, String> {
    if !valid_client_id(client_id) || request_id.is_empty() || request_id.len() > 128 {
        return Err("人机验证提交参数无效".into());
    }
    if !matches!(status, "verified" | "cancelled" | "timeout" | "failed") {
        return Err("人机验证提交状态无效".into());
    }
    let mut reg = registry().lock().map_err(|_| "人机验证通道暂不可用".to_string())?;
    reg.prune();
    let Some(mut entry) = reg.entries.remove(request_id) else {
        return Ok(json!({ "accepted": false, "reason": "expired" }));
    };
    if entry.client_id.as_deref() != Some(client_id) {
        reg.entries.insert(request_id.to_string(), entry);
        return Err("验证任务归属与当前客户端不匹配".into());
    }
    let outcome = match status {
        "verified" => match entry.spec.verify_result(result) {
            Ok(verified) => Ok(verified),
            Err(err) => {
                reg.entries.insert(request_id.to_string(), entry);
                return Err(err);
            }
        },
        "cancelled" => Err("用户取消了人机验证".into()),
        "timeout" => Err("人机验证超时".into()),
        _ => Err("人机验证未能完成".into()),
    };
    if let Some(tx) = entry.tx.take() {
        let _ = tx.send(outcome);
    }
    Ok(json!({ "accepted": true }))
}
