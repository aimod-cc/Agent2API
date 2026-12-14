//! 4 桶轮询的编排层（P3）：把 `exits` 状态机、`rotate` 网络与 `route` 试探
//! 串成一个**有界的**重试循环。
//!
//! ── 循环语义（与 oc2api `rotate.go` 的 anonymous retry walk 对齐）────
//!   1. 每个出口最多被尝试 **一次**（`exclude` 集合保证不回头）；
//!   2. 总试探预算 = `min(桶数, max_exits)`；
//!   3. 判决映射（`exits::Action`）：
//!      - 传输失败 / 5xx / 401·403 / 阵发 429 → 换下一个桶重发（不动状态机以外的东西）；
//!      - 硬 429 → cordon 该桶；若 `can_rotate`（30 分钟地板或硬 429 强推）则
//!        **同步**换 IP，成功后解除封锁并允许本请求再试一次该桶；换 IP 失败则
//!        保留封锁、换下一个桶；
//!   4. 全部桶都失败 → 返回最后一个错误（调用方如实 503，不伪装成配额）。
//!
//! ── 与"旧链路"的隔离 ────────────────────────────────────────
//! 编排层只被 `providers::custom::forward` 的 chat 分支在 `zenFree` 记录键
//! 开启时调用；账本与状态是**进程级单例**（`OnceLock<Mutex<Pool>>`），不落
//! 账号记录、不参与云同步。换 IP 的 12s 观察期与分裂判决是 P5 的增强，本期
//! 不做（首期只允许预算与硬 429 触发，见项目决策记录）。

use std::sync::Arc;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde_json::Value;

use super::exits::{Action, Bucket, Pool, Verdict};
use super::route::{self, Attempt, AttemptFailure, AttemptOutcome, QuotaKind};
use super::wire::ToolRenames;
use super::{bun, rotate};

/// 每桶每日成功调用预算（用户 2026-12-14 决策：32，对齐 oc3113）
pub const DEFAULT_REQUEST_BUDGET: u64 = 32;

/// 单请求内的最大出口试探数（4 桶全试一遍）
pub const DEFAULT_MAX_EXITS: usize = 4;

/// 编排配置（来自 `zenFree.pool` 记录键，缺省值见常量）。
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub request_budget: u64,
    pub free_tier_block_seconds: u64,
    pub max_exits: usize,
    pub ttfb_ms: u64,
    pub timeout_ms: u64,
    pub allow_rotate: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            request_budget: DEFAULT_REQUEST_BUDGET,
            free_tier_block_seconds: super::record::DEFAULT_FREE_TIER_BLOCK_SECONDS,
            max_exits: DEFAULT_MAX_EXITS,
            ttfb_ms: 60_000,
            timeout_ms: 300_000,
            allow_rotate: true,
        }
    }
}

/// 一个桶的运行配置（由调用方从代理池条目现场解析出来）。
#[derive(Debug, Clone)]
pub struct BucketSpec {
    /// 代理池条目 id（稳定键）
    pub id: String,
    /// 展示名
    pub name: String,
    /// agent 地址（`http://host:port`，egress-agent 同端口即 healthz/rotate/CONNECT）
    pub agent_url: String,
    /// 共享密钥（CONNECT 与 /rotate 的 Basic 凭据）
    pub secret: String,
    /// 出口代理 URL（`http://user:pass@host:port`），交给 Bun 的 HTTPS_PROXY
    pub proxy_url: String,
}

impl BucketSpec {
    pub fn agent(&self) -> rotate::Agent {
        rotate::Agent {
            base: self.agent_url.clone(),
            secret: self.secret.clone(),
        }
    }
}

/// 编排成功后的产物（已装配好响应侧还原层）。
pub struct Served {
    pub status: u16,
    /// 已按改名表还原工具名的 chat SSE 字节流
    pub stream: Box<dyn futures::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + Unpin>,
    /// 本次真正使用的桶下标（账本/排障用）
    pub bucket: usize,
    /// 本次探测过的桶数
    pub probes: usize,
}

/// 编排结果。
pub enum Outcome {
    /// 某个桶成功返回 2xx
    Served(Served),
    /// 所有出口都失败（含换 IP 失败）；`message` 为最后一轮的真实原因
    Exhausted {
        message: String,
        /// 是否至少有某桶被判为硬 429（决定对外文案与是否值得重试）
        quota_exhausted: bool,
    },
}

/// 进程级池状态（按桶 id 重建，不落库）。
fn registry() -> &'static Mutex<Option<Pool>> {
    static POOL: OnceLock<Mutex<Option<Pool>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(None))
}

fn lock_registry() -> MutexGuard<'static, Option<Pool>> {
    match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 用最新配置同步池：新桶插入、消失的桶移除、存在的桶按 id 继承状态。
pub fn sync_buckets(specs: &[BucketSpec], cordon_ms: u64) {
    let mut guard = lock_registry();
    let next: Vec<Bucket> = specs
        .iter()
        .map(|spec| Bucket::new(&spec.id, &spec.name))
        .collect();
    let mut pool = match guard.take() {
        Some(previous) => {
            let mut pool = Pool::rebuild(&previous, next);
            pool.cordon_ms = cordon_ms;
            pool
        }
        None => {
            let mut pool = Pool::new(next);
            pool.cordon_ms = cordon_ms;
            pool
        }
    };
    // 配置驱动的同步不开账（账本翻页在请求路径上按 UTC 日做）
    *guard = Some(pool);
}

/// 观测快照（面板/排障用；不含任何凭据）。
pub fn snapshot() -> Vec<Value> {
    let guard = lock_registry();
    let Some(pool) = guard.as_ref() else {
        return Vec::new();
    };
    let now = super::session::now_ms();
    pool.buckets()
        .iter()
        .map(|bucket| {
            serde_json::json!({
                "id": bucket.id,
                "name": bucket.name,
                "healthy": bucket.healthy,
                "cordoned": bucket.cordoned(now),
                "demoted": bucket.demoted(now),
                "cooling": bucket.cooling(now),
                "inflight": bucket.inflight,
                "spentToday": bucket.spent_today,
                "lastRotateAt": bucket.last_rotate_at,
            })
        })
        .collect()
}

/// UTC 日序号（账本翻页键）
pub fn utc_day(now_ms: u64) -> i64 {
    (now_ms / 86_400_000) as i64
}

/// 编排一次完整请求：选桶 → 试探 → 判决 → 重试/换 IP。
///
/// 调用方保证 `specs` 与目标池一致（`sync_buckets` 已先调用）。
pub async fn send(
    specs: &[BucketSpec],
    policy: Policy,
    conversation: &str,
    api_key: &str,
    upstream_model: &str,
    body: &Value,
) -> Outcome {
    if specs.is_empty() {
        return Outcome::Exhausted {
            message: "Zen 免费档出口池为空（请先配置出口桶）".to_string(),
            quota_exhausted: false,
        };
    }
    let now = super::session::now_ms();
    let day = utc_day(now);
    {
        let mut guard = lock_registry();
        if guard.is_none() {
            return Outcome::Exhausted {
                message: "Zen 免费档出口池未初始化".to_string(),
                quota_exhausted: false,
            };
        }
        if let Some(pool) = guard.as_mut() {
            pool.roll_ledger(day);
        }
    }
    let mut tried: Vec<usize> = Vec::new();
    let mut quota_exhausted = false;
    let mut last_message = String::new();
    let limit = policy.max_exits.max(1).min(specs.len());
    let mut attempts = 0usize;
    while attempts < limit {
        let (index, budget_ok) = {
            let mut guard = lock_registry();
            let Some(pool) = guard.as_mut() else {
                break;
            };
            let Some(index) =
                pool.next_excluding(conversation, now, false, &tried)
            else {
                break;
            };
            (index, pool.within_budget(index, day, Some(policy.request_budget)))
        };
        if !budget_ok {
            // 预算耗尽：按阵发限流处理（不换 IP，换下一个桶）
            let mut guard = lock_registry();
            if let Some(pool) = guard.as_mut() {
                pool.record(index, Verdict::Throttled, now);
                pool.release(index);
            }
            tried.push(index);
            last_message = format!(
                "出口 {} 今日预算已用尽（{} 次/日）",
                specs.get(index).map(|spec| spec.name.as_str()).unwrap_or("?"),
                policy.request_budget
            );
            attempts += 1;
            continue;
        }
        let spec = &specs[index];
        let result = route::attempt(Attempt {
            requested_model: "",
            upstream_model,
            body: body.clone(),
            api_key,
            proxy: Some(spec.proxy_url.clone()),
            conversation_seed: conversation,
            ttfb_ms: policy.ttfb_ms,
            timeout_ms: policy.timeout_ms,
        })
        .await;
        tried.push(index);
        attempts += 1;
        match result {
            Ok(outcome) => {
                {
                    let mut guard = lock_registry();
                    if let Some(pool) = guard.as_mut() {
                        pool.record(index, Verdict::Ok, now);
                        pool.release(index);
                        pool.note_success(index, day);
                    }
                }
                let renames: Arc<ToolRenames> = Arc::new(outcome.renames);
                let stream = super::restore::RestoreStream::new(outcome.stream, renames);
                return Outcome::Served(Served {
                    status: outcome.status,
                    stream: Box::new(stream),
                    bucket: index,
                    probes: attempts,
                });
            }
            Err(failure) => {
                last_message = describe_failure(spec, &failure);
                let verdict = verdict_of(&failure);
                let action = {
                    let mut guard = lock_registry();
                    let Some(pool) = guard.as_mut() else { break };
                    let action = pool.record(index, verdict, now);
                    pool.release(index);
                    action
                };
                match action {
                    Action::RotateIp => {
                        quota_exhausted = true;
                        if !policy.allow_rotate {
                            continue;
                        }
                        let can = {
                            let guard = lock_registry();
                            guard
                                .as_ref()
                                .is_some_and(|pool| pool.can_rotate(index, now, true))
                        };
                        if !can {
                            continue;
                        }
                        if rotate_bucket(spec, policy.free_tier_block_seconds).await {
                            let mut guard = lock_registry();
                            if let Some(pool) = guard.as_mut() {
                                pool.lift_cordon(index);
                                pool.mark_rotate(index, now);
                            }
                            // 换 IP 成功：允许本请求再试一次该桶
                            if let Some(position) = tried.iter().position(|item| *item == index) {
                                tried.remove(position);
                            }
                        } else {
                            let mut guard = lock_registry();
                            if let Some(pool) = guard.as_mut() {
                                pool.mark_rotate(index, now);
                            }
                        }
                    }
                    Action::RetryOtherExit => {}
                    Action::None => {}
                }
            }
        }
    }
    Outcome::Exhausted {
        message: if last_message.is_empty() {
            "Zen 免费档全部出口均不可用".to_string()
        } else {
            last_message
        },
        quota_exhausted,
    }
}

fn verdict_of(failure: &AttemptFailure) -> Verdict {
    match failure.status {
        0 => Verdict::Transport,
        401 | 403 => Verdict::Denied,
        429 => match failure.quota {
            Some(QuotaKind::HardExhausted) => Verdict::QuotaExhausted,
            _ => Verdict::Throttled,
        },
        500..=599 => Verdict::Server,
        _ => Verdict::Throttled,
    }
}

fn describe_failure(spec: &BucketSpec, failure: &AttemptFailure) -> String {
    let status = if failure.status == 0 {
        "传输失败".to_string()
    } else {
        format!("HTTP {}", failure.status)
    };
    if failure.message.is_empty() {
        format!("出口 {}：{status}", spec.name)
    } else {
        format!("出口 {}：{status} — {}", spec.name, failure.message)
    }
}

/// 换一个桶的 IP：healthz → /rotate → 轮询 IP 变化。
async fn rotate_bucket(spec: &BucketSpec, block_seconds: u64) -> bool {
    let Ok(client) = build_agent_client() else {
        return false;
    };
    let budget_seconds = block_seconds.max(420);
    let rotation = spec
        .agent()
        .rotate(
            &client,
            rotate::RotateBudget {
                timeout: Duration::from_secs(budget_seconds),
                ..Default::default()
            },
        )
        .await;
    rotation.ok
}

fn build_agent_client() -> Result<reqwest::Client, String> {
    // 设备 agent 在 Tailscale 内网：直连，不沿用系统代理
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("构造 agent 客户端失败：{error}"))
}

/// 把记录上的 `zenFree.pool` 解析成 `Policy`（坏值按缺省）。
pub fn policy_from_record(zen_free: &Value) -> Policy {
    let pool = zen_free.get("pool");
    let number = |key: &str| {
        pool.and_then(|pool| pool.get(key))
            .and_then(Value::as_u64)
    };
    Policy {
        request_budget: number("requestBudget")
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_REQUEST_BUDGET),
        free_tier_block_seconds: number("freeTierBlockSeconds")
            .filter(|value| *value > 0)
            .unwrap_or(super::record::DEFAULT_FREE_TIER_BLOCK_SECONDS),
        ..Policy::default()
    }
}

/// 从记录上的 `bucketIds` 选出本次生效的桶（保序、去重）。
pub fn selected_ids(zen_free: &Value, available: &[BucketSpec]) -> Vec<usize> {
    let Some(ids) = zen_free
        .get("pool")
        .and_then(|pool| pool.get("bucketIds"))
        .and_then(Value::as_array)
    else {
        return (0..available.len()).collect();
    };
    if ids.is_empty() {
        return (0..available.len()).collect();
    }
    let mut selected = Vec::new();
    for id in ids {
        let Some(text) = id.as_str() else { continue };
        if let Some(position) = available
            .iter()
            .position(|spec| spec.id == text)
        {
            if !selected.contains(&position) {
                selected.push(position);
            }
        }
    }
    selected
}

/// Bun 桥可用的前置检查（Bun 不可用时调用方应如实报错而不是静默降级）。
pub async fn bun_ready() -> Result<(), String> {
    bun::ensure_script().map(|_| ())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn specs() -> Vec<BucketSpec> {
        ["owin10-mobile", "owin10-telecom", "cc9", "one6-telecom"]
            .iter()
            .enumerate()
            .map(|(index, name)| BucketSpec {
                id: format!("px_{index}"),
                name: name.to_string(),
                agent_url: format!("http://10.0.0.{index}:10001"),
                secret: "s".to_string(),
                proxy_url: format!("http://s:s@10.0.0.{index}:10001"),
            })
            .collect()
    }

    #[test]
    fn utc_day_flips_at_midnight() {
        assert_eq!(utc_day(0), 0);
        assert_eq!(utc_day(86_400_000 - 1), 0);
        assert_eq!(utc_day(86_400_000), 1);
    }

    #[test]
    fn policy_defaults_and_overrides() {
        let policy = policy_from_record(&json!({}));
        assert_eq!(policy.request_budget, 32);
        assert_eq!(policy.max_exits, 4);
        let policy = policy_from_record(&json!({
            "pool": {"requestBudget": 8, "freeTierBlockSeconds": 600}
        }));
        assert_eq!(policy.request_budget, 8);
        assert_eq!(policy.free_tier_block_seconds, 600);
        // 0 是坏值 → 缺省
        let policy = policy_from_record(&json!({"pool": {"requestBudget": 0}}));
        assert_eq!(policy.request_budget, 32);
    }

    #[test]
    fn verdict_mapping_matches_red_lines() {
        let failure = |status: u16, quota: Option<QuotaKind>| AttemptFailure {
            status,
            quota,
            retry_after: None,
            message: String::new(),
            used_exit: true,
        };
        assert_eq!(verdict_of(&failure(0, None)), Verdict::Transport);
        assert_eq!(verdict_of(&failure(403, None)), Verdict::Denied);
        assert_eq!(verdict_of(&failure(401, None)), Verdict::Denied);
        assert_eq!(
            verdict_of(&failure(429, Some(QuotaKind::HardExhausted))),
            Verdict::QuotaExhausted
        );
        assert_eq!(
            verdict_of(&failure(429, Some(QuotaKind::Throttle))),
            Verdict::Throttled
        );
        assert_eq!(verdict_of(&failure(502, None)), Verdict::Server);
        assert_eq!(verdict_of(&failure(404, None)), Verdict::Throttled);
    }

    #[test]
    fn bucket_selection_respects_bucket_ids() {
        let specs = specs();
        let all = selected_ids(&json!({}), &specs);
        assert_eq!(all, vec![0, 1, 2, 3]);
        let two = selected_ids(&json!({"pool": {"bucketIds": ["px_2", "px_0"]}}), &specs);
        assert_eq!(two, vec![2, 0]);
        // 未知 id 被忽略；重复去重
        let partial = selected_ids(
            &json!({"pool": {"bucketIds": ["nope", "px_1", "px_1"]}}),
            &specs,
        );
        assert_eq!(partial, vec![1]);
    }

    #[test]
    fn describe_failure_names_bucket_without_secret() {
        let spec = &specs()[1];
        let failure = AttemptFailure {
            status: 429,
            quota: Some(QuotaKind::HardExhausted),
            retry_after: Some("86400".to_string()),
            message: "free usage limit".to_string(),
            used_exit: true,
        };
        let text = describe_failure(spec, &failure);
        assert!(text.contains("owin10-telecom"));
        assert!(text.contains("429"));
        assert!(!text.contains("s:s"), "secret must never leak");
    }
}
