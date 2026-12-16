//! 全局账号队列的转发循环（从 `mod.rs` 拆出）。
//!
//! ── 一条队列，两层动作 ────────────────────────────────────
//! `mod.rs` 的 `forward()` 负责**协议无关的一次转发**：去重排队 → 交给本模块
//! → 把结果（流 / 聚合体）交还 axum。本模块负责**选谁去发**：
//!
//! ```text
//! 候选家 = 清单里有这个模型名的 provider（router::route_for_forward）
//! 账号循环：在候选家的全部账号里按**全局优先级**选一个
//!   └ 一次发送（该账号所属 provider 的适配器；含退避重试 + 401 刷新后重试一次）
//!        └ 429 → 标记该账号对该模型冷却，回到账号循环选下一个（可能换了一家）
//! ```
//!
//! 曾经是「外层按 provider 路由优先级轮询、内层在该家账号里选路」两层循环；
//! 现在各家的账号排在同一条队里，先用哪一家由账号优先级本身决定，provider
//! 只是每个账号的属性（决定用哪个适配器发）。候选池按 provider 过滤只剩一个
//! 目的：不把不提供该模型的家的账号放进来。
//!
//! ── 错误分类怎么驱动控制流（架构文档 §4.2 的三个动作）────────
//!   1. `QuotaLimited` → 标记该账号对该模型冷却 + 换下一个候选账号；
//!   2. `TokenExpired` → 调 `refresh_access_token` 刷新凭证，**同一账号**
//!      原样重试一次（只一次：再失败按普通失败处理，不会空转）；
//!   3. `Fatal` → 原样透传给客户端。
//!
//! 分类由适配器给出，本模块只按这三档行动 —— 于是「11128 要退避、6004 是限额」
//! 这类 provider 知识全在适配器里，本文件对「上游是哪一家」一无所知。
//!
//! ── 退避重试（11128）为什么留在这里 ─────────────────────────
//! 架构文档 §4.3 明确要求「11128 退避逻辑保持在转发层」：**循环**在这里
//! （打日志、睡、再发），而「哪个码要退避、退多久、文案怎么写」由适配器的
//! `retry_advice` 给出。这样既能满足契约，又不会让具体错误码漏进本文件。
//!
//! ── 有状态 provider 的分流（W5-T-d4，架构文档 §4.2.1）─────────
//! 有状态 provider（如 CatPaw；清单见各自 `mod.rs` 的 `is_stateful`）
//! **只替换「一次发送」，不替换账号循环**：选路、
//! telemetry 记账全部共用；不走 `build_chat_request` 那条路，因为会话式协议的
//! 「一次发送」是 round + turn + 工具循环，产出的是同形的 `ForwardOutcome`
//! 而不是 `reqwest::Response`。分流点是账号循环里的一处 `if adapter.is_stateful()`，
//! 实现见 `attempt_stateful`（只做「凭证 → 记账 → 转发 → 错误透传」；
//! 无状态路径的重试 / 刷新动作不套用，适配器给的 `classify_conversation_error`
//! 只取其中的限额**记账**语义，标记冷却后仍按队列顺延）。
//!
//! ── 内容处理（系统提示词 + 脱敏）在哪一步生效 ─────────────────
//! 见 `payload.rs`：两层处理只在某一家即将发送前落到**副本**上。本文件负责
//! 在正确时机调 [`send_body`]（选路与凭证就绪之后、构造请求之前），同一家
//! 同池同降级状态的发送体在本次请求内只算一次（换到同一家的另一个账号时复用）。
//!
//! ── 内容拦截的补救（动作 0）为什么也在本文件 ──────────────────
//! 上游按**逐字**匹配审核，撞上就是 HTTP 400 —— 那多半是客户端 system 模板
//! 的指纹误报（见 `core::sanitize`）。补救分两步：**换最小中性提示词立刻重发
//! 一次**（就在下面的账号内发送循环里，与 401 刷新重试同一位置），并触发降级
//! 状态机（`core::degrade`）让后续请求直接带中性提示词出门。两步都不换账号、
//! 不罚账号 —— 内容问题不是账号问题（照搬参考项目的 `ErrContentBlocked`）。
//!
//! ── 旁路记账（usage）────────────────────────────────────────
//! 每一轮账号尝试都 `telemetry.note_attempt(...)`，并带上 provider id ——
//! 报表按「实际承载这次请求的家」记账，而不是按客户端请求的模型名猜。
//!
//! 同一处还要配一次 `note_attempt_started(provider_id, account)`，并在本轮定局时
//! `finish_last_attempt(status, error)` —— 那一对写的是**尝试明细链**
//! （请求日志「重试」列的弹层要显示「A → B → C」），与 `note_attempt` 的
//! 「最后一次为准」不同，它是追加式历史。两个出口（成功 `break response`、
//! 失败 `Err(failure)`）各记一次，所以明细条数恒等于 `attempts`。
//! **改这里的任何一条出口路径时都要一并检查那两处**：漏一处就会让明细
//! 比 attempts 少一条（前端会显示一条「无状态码、无错误」的悬空项）。
//!
//! ── 逐请求的日志一律不进运行日志页（本次改造）───────────────────
//! 本文件里凡是「每转发一次就会发生」的事件（换号顺延、退避重试、401 刷新、
//! 限额降级、上游报错、代理回退）都只写**终端**（`console_line`）或**请求
//! 日志**（明细的 `error` / `retries` / `notice`）—— 运行日志页只留「不随
//! 请求量增长的网关自身状态事件」（启动、登录、账号增删改、凭证维护、
//! 模型目录刷新、定时任务、账号被标记限额）。判断一条日志该去哪边，就看
//! **它的条数会不会跟着用户发请求一起涨**。

#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use serde_json::{json, Value};

#[cfg(test)]
use crate::server::core::account_store::policy_cooldowns::ClearedCooldown;
#[cfg(test)]
use crate::server::core::providers::adapter::{adapter_for, ProviderAdapter, RetryDecision, UpstreamErrorClass};
#[cfg(test)]
use crate::server::logging;
#[cfg(test)]
#[allow(unused_imports)]
use crate::server::core::providers::ProviderKind;
#[cfg(test)]
use crate::server::errors::GatewayError;
#[cfg(test)]
use super::request::TransportRequest;
#[cfg(test)]
use super::{cancellation, rotate, UpstreamService};

mod account_send;
mod budget;
mod custom_stateful;
mod deliver;
mod dispatch;
mod helpers;
mod queue;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod retry_tests;

pub(super) use budget::{take_switch, OutboundFailure, RetryBudget};
#[cfg(test)]
use budget::{fallback_retry_advice, transient_retry_advice, transport_retry_advice, PAYLOAD_SIZE_REJECTION_STATUSES, TRANSIENT_RETRY_STATUSES};
pub(super) use custom_stateful::{attempt_custom, attempt_stateful};
pub(super) use deliver::log_aggregated;
#[cfg(test)]
use deliver::mark_conversation_limited;
pub(super) use dispatch::forward_with_providers;
pub(super) use helpers::{attach_slot, cap_cleared, frame_policy_of, limit_model_label, model_of};
#[allow(unused_imports)]
pub(super) use helpers::recovered_event_messages;
#[cfg(test)]
use helpers::send_with_retry;
