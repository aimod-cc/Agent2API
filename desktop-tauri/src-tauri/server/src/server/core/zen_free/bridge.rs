//! 转发链路的接入层：`providers::custom::forward` 的 chat 分支在
//! `zenFree` 记录键开启时调用 [`handle`]，把整条请求交给 v2 车道
//! （编排 → 出口 → Bun → 响应侧还原），最后装配成 `ForwardOutcome`。
//!
//! ── 为什么单独一层 ────────────────────────────────────────────
//! 编排层（`orchestrator`）与协议层（`route` 等）都**不知道**转发链的
//! 类型（`ForwardOutcome` / guard / telemetry / FramePolicy）。放在这里
//! 做转换，P1–P3 的模块保持可单测、不依赖 `providers::custom`；将来
//! 换接线点（例如把网关搬到别的入口）也只动本文件。
//!
//! ── gate ────────────────────────────────────────────────────
//! 只有四个条件同时成立才走 v2：
//!   1. 提供商记录开了 `zenFree`（缺键 = 旧行为，一字不改）；
//!   2. 请求是 chat/completions 协议（其它协议由外层已分派）；
//!   3. 上游裸模型判定为免费档（`route::admit`，付费模型落回旧链路）；
//!   4. 端点不是 `/zen/v1` 旧面（旧端点在 v2 也是 403，没有可试的余地）。
//!
//! `AGENT2API_ZENFREE=0` 作为紧急 kill switch：置 0 后所有记录键失效，
//! 全部落回旧链路，不需要改库。
//!
//! ── 出口池的来源 ──────────────────────────────────────────────
//! `zenFree.pool.bucketIds` 里存的是**代理池条目 id**（用户在「网络代理」
//! 页手工添加的 egress-agent 入口）。每次请求从这里解析出当前可用的桶
//! （条目被禁用/删除就自动少一个桶，不会报错），再同步给编排层做状态继承。

use std::sync::Arc;

use axum::http::HeaderMap;
use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::egress;
use crate::server::core::proxy_pool;
use crate::server::core::upstream::connections::ConnectionGuard;
use crate::server::core::upstream::sse::{FramePolicy, ModelRewrite};
use crate::server::core::upstream::usage::RequestTelemetry;
use crate::server::core::upstream::{ForwardOutcome, ForwardStream, InFlightGuard};
use crate::server::errors::GatewayError;

use super::orchestrator::{self, BucketSpec, Outcome, Policy};
use super::{record, route};

/// 本账号/这条请求是否走 v2 车道；以及要用的上游裸模型名。
///
/// 返回 `None` 表示落回旧链路（v1 伪装或普通自定义家转发）。
pub fn gate(provider: &Value, body: &Value, base_url: &str, api_key: &str) -> Option<String> {
    if std::env::var("AGENT2API_ZENFREE").ok().as_deref() == Some("0") {
        return None;
    }
    let zen_free = provider.get("zenFree")?;
    if !record::enabled(zen_free) {
        return None;
    }
    if custom_providers::is_opencode_go_endpoint(base_url) {
        return None;
    }
    let requested = body.get("model").and_then(Value::as_str).unwrap_or("");
    if requested.trim().is_empty() {
        return None;
    }
    // 别名解析（客户端名 → 上游裸 ID）由 custom_providers 的绑定期回答；
    // 这里拿到的就是真正要发给上游的名字。
    let upstream = custom_providers::bindings::resolve(provider, requested)
        .map(|(target, _)| target)
        .unwrap_or_else(|| requested.to_string());
    let _ = api_key;
    route::admit(body, &upstream)
}

/// 从记录 + 代理池解析出本次可用的出口桶。
pub fn bucket_specs(zen_free: &Value) -> Vec<BucketSpec> {
    let ids: Vec<String> = zen_free
        .get("pool")
        .and_then(|pool| pool.get("bucketIds"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let entries = proxy_pool::raw_items();
    let mut specs = Vec::new();
    for id in ids {
        let Some(item) = entries
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
        else {
            // 条目被删：跳过（不阻塞请求），排障由面板的池快照体现
            continue;
        };
        if !proxy_pool::is_enabled(item) {
            continue;
        }
        let Ok(proxy) = proxy_pool::resolve_reference(&id) else {
            continue;
        };
        let host = proxy.host.clone();
        let port = proxy.port.unwrap_or(0);
        let agent_url = format!("http://{host}:{port}");
        specs.push(BucketSpec {
            id: id.clone(),
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string(),
            agent_url,
            secret: proxy.password.clone(),
            proxy_url: egress::proxy_url_plain(&proxy),
        });
    }
    specs
}

/// 走 v2 车道的一次完整转发。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle(
    provider: &Value,
    account_id: &str,
    base_url: &str,
    api_key: &str,
    upstream_model: &str,
    body: &Value,
    client_headers: &HeaderMap,
    stream: bool,
    telemetry: &Arc<RequestTelemetry>,
    slot: &mut Option<InFlightGuard>,
    connections: &mut ConnectionGuard,
) -> Result<ForwardOutcome, GatewayError> {
    let _ = (client_headers, account_id);
    let zen_free = provider
        .get("zenFree")
        .cloned()
        .unwrap_or(Value::Null);
    let mut specs = bucket_specs(&zen_free);
    if specs.is_empty() {
        return Err(GatewayError::with_status(
            503,
            "Zen 免费档已启用但没有可用出口桶：请在「网络代理」添加出口后在预设卡里勾选",
        ));
    }
    // 只保留记录里显式选中的桶（空选择 = 全部）
    let selected = orchestrator::selected_ids(&zen_free, &specs);
    specs = selected.into_iter().map(|index| specs[index].clone()).collect();
    orchestrator::bun_ready()
        .await
        .map_err(|error| GatewayError::with_status(503, error))?;
    let policy = orchestrator::policy_from_record(&zen_free);
    orchestrator::sync_buckets(&specs, policy.free_tier_block_seconds * 1000);
    let seed = crate::server::core::providers::custom::emulation::conversation_seed(body);
    let _ = base_url;
    // v2 分支在 `rewrite_for_route` 之前接管，body 里的 `model` 仍是客户端名
    // （可能是别名）。上游只认免费档的**裸 ID**，这里统一改写；响应侧回写给
    // 客户端时用的是原始 `requested`（见下方 ModelRewrite）。
    let mut shaped = body.clone();
    if let Some(object) = shaped.as_object_mut() {
        object.insert("model".to_string(), Value::String(upstream_model.to_string()));
    }
    let outcome = orchestrator::send(
        &specs,
        policy,
        &seed,
        api_key,
        upstream_model,
        &shaped,
    )
    .await;
    match outcome {
        Outcome::Exhausted { message, .. } => Err(GatewayError::with_status(
            503,
            format!("Zen 免费档全部出口暂时不可用：{message}"),
        )),
        Outcome::Served(served) => {
            let requested = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let rewrite = if requested.is_empty() {
                None
            } else {
                Some(ModelRewrite { requested })
            };
            if stream {
                let inner = crate::server::core::upstream::cancellation::cancellable(
                    Box::pin(served.stream),
                    telemetry.cancel_token(),
                );
                Ok(ForwardOutcome::Stream {
                    status: served.status,
                    stream: Box::new(ForwardStream::from_translated(
                        inner,
                        slot.take(),
                        connections.handoff(),
                        telemetry.clone(),
                        FramePolicy::with_rewrite(rewrite),
                    )),
                })
            } else {
                let aggregated = crate::server::core::upstream::aggregate::aggregate_frame_stream(
                    Box::pin(served.stream),
                    telemetry.clone(),
                    FramePolicy::with_rewrite(rewrite),
                )
                .await?;
                Ok(ForwardOutcome::Completion {
                    body: aggregated.body,
                })
            }
        }
    }
}

/// 给预设卡/诊断用的池快照（不含凭据）。
pub fn pool_snapshot() -> Vec<Value> {
    orchestrator::snapshot()
}

/// 记录键的策略视图（面板未做设置页，此函数供排障与将来的接口复用）。
pub fn policy_of(provider: &Value) -> Policy {
    provider
        .get("zenFree")
        .map(orchestrator::policy_from_record)
        .unwrap_or_default()
}
