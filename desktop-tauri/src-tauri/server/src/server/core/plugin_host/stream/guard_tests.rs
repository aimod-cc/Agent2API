//! `RpcStream` 流式空闲超时、心跳防续命与 `[DONE]` 后短宽限期收尾单元测试。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent2api_provider_protocol as proto;
use futures::StreamExt;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;

use super::{workbuddy, FailureSlot, RpcStream};
use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host::{Host, HostOptions, StreamEvent};
use crate::server::core::upstream::stall::IDLE_TIMEOUT_PREFIX;
use crate::server::core::upstream::usage::RequestTelemetry;

fn test_host() -> Arc<Host> {
    Arc::new(Host::new(
        HostOptions::new("unused-test-plugin"),
        Arc::new(super::super::tests::TestCallbacks),
    ))
}

fn new_stream(
    provider: &'static str,
    telemetry: Arc<RequestTelemetry>,
    failure: Option<FailureSlot>,
    defer_initial_error: bool,
) -> (UnboundedSender<StreamEvent>, RpcStream) {
    let host = test_host();
    let lease = host.activity.acquire().expect("新建测试宿主租约应可用");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = RpcStream::with_pending_deferred(
        provider,
        host,
        1,
        rx.into(),
        None,
        telemetry,
        failure,
        None,
        lease,
        defer_initial_error,
    );
    (tx, stream)
}

async fn drain(mut stream: RpcStream) -> String {
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        let bytes = item.expect("正常 SSE 收尾流不应返回裸 io::Error");
        out.extend_from_slice(&bytes);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `[DONE]` 后插件挂起不发 `Done(Ok)`：短宽限期到期后按正常 200 收口，保留完整 Token，无错误记录。
#[tokio::test]
async fn done_then_hang_finishes_cleanly_with_tokens_preserved() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("demo", telemetry.clone(), Some(failure.clone()), false);
    let _keep_open = tx.clone();
    let stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(60));

    let _ = tx.send(StreamEvent::Chunk(
        br#"data: {"choices":[{"delta":{"content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":15,"completion_tokens":7,"total_tokens":22}}"#
            .to_vec(),
    ));
    let _ = tx.send(StreamEvent::Chunk(b"\n\ndata: [DONE]\n\n".to_vec()));

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("[DONE] 后挂起应在宽限期到期后正常收口");
    assert!(output.contains("\"content\":\"hello\""), "正文应完整下发: {output}");
    assert!(output.contains("data: [DONE]"), "应下发终结帧: {output}");
    assert!(!output.contains("proxy_error"), "不应补发错误帧: {output}");
    assert!(
        failure.lock().unwrap().is_none(),
        "正常收口不应写入 failure 槽位"
    );
    let snap = telemetry.snapshot();
    assert!(snap.error.is_none(), "不应写入 telemetry.error: {:?}", snap.error);
    assert_eq!((snap.prompt_tokens, snap.completion_tokens, snap.total_tokens), (15, 7, 22));
}

/// 无尾空行的独立 `data: [DONE]\n` 后挂起：仍识别为已完成并按 `done_grace` 正常收口。
#[tokio::test]
async fn done_without_trailing_blank_line_arms_done_grace_and_finishes_cleanly() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("demo", telemetry.clone(), Some(failure.clone()), false);
    let _keep_open = tx.clone();
    let stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(60));

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n".to_vec(),
    ));

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("无尾空行的 data: [DONE]\\n 应武装 done_grace 并正常收口");
    assert!(output.contains("data: [DONE]\n"));
    assert!(!output.contains("proxy_error"));
    assert!(failure.lock().unwrap().is_none());
    let snap = telemetry.snapshot();
    assert!(snap.error.is_none());
    assert_eq!(snap.total_tokens, 5);
}

/// `[DONE]` 后插件持续发 `: keepalive\n\n` 与空分片：不重置 `done_grace`，到期后立即收口。
#[tokio::test]
async fn post_done_keepalives_and_empty_chunks_do_not_extend_done_grace() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, stream) = new_stream("demo", telemetry.clone(), None, false);
    let stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(60));

    let sender = tokio::spawn(async move {
        let _ = tx.send(StreamEvent::Chunk(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
        ));
        for idx in 0..40 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let bytes = if idx % 2 == 0 {
                b": keepalive\n\n".to_vec()
            } else {
                Vec::new()
            };
            if tx.send(StreamEvent::Chunk(bytes)).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("[DONE] 后持续保活不得重置 done_grace");
    sender.abort();
    assert!(
        started.elapsed() < Duration::from_millis(350),
        "应在 done_grace 附近收口而非被 keepalive 续命: {:?}",
        started.elapsed()
    );
    assert!(output.contains("data: [DONE]"));
    assert!(!output.contains(": keepalive"), "[DONE] 之后的纯 SSE 心跳注释不应再下发: {output}");
    assert!(!output.contains("proxy_error"));
    assert!(telemetry.snapshot().error.is_none());
}

/// 未见 `[DONE]` 前静默超时：半截 SSE 帧前补 `\n\n` 边界，即使携带生产形态 `failure = Some(...)`
/// 也必须下发 `proxy_error` 与 `data: [DONE]\n\n`，并记录 504 `upstream_timeout`。
#[tokio::test]
async fn idle_timeout_before_done_pads_boundary_and_always_emits_done_with_failure_slot() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("demo", telemetry.clone(), Some(failure.clone()), false);
    let _keep_open = tx.clone();
    let stream = stream
        .with_idle_timeout(Duration::from_millis(60))
        .with_done_grace(Duration::from_secs(5));

    // 发送一个没有换行的半截 SSE 帧后静默
    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"half".to_vec(),
    ));

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("静默超时应在设定窗口内触发并结束流");

    assert!(
        output.contains("half\n\ndata: {\"error\":"),
        "半截 SSE 帧后必须先补 \\n\\n 边界再输出错误帧: {output:?}"
    );
    assert!(output.contains(IDLE_TIMEOUT_PREFIX), "错误帧应包含空闲超时文案: {output}");
    assert!(output.contains("\"type\":\"proxy_error\""), "应输出 proxy_error: {output}");
    assert!(
        output.ends_with("data: [DONE]\n\n"),
        "即使携带 failure 槽位（WASM 生产形态），流式空闲超时也必须补发 [DONE]: {output:?}"
    );
    let captured = failure
        .lock()
        .unwrap()
        .clone()
        .expect("应记录 504 upstream_timeout 失败槽位");
    assert_eq!(captured.status_code, 504);
    assert_eq!(captured.code.as_deref(), Some("upstream_timeout"));
    assert!(
        telemetry
            .snapshot()
            .error
            .as_deref()
            .is_some_and(|msg| msg.starts_with(IDLE_TIMEOUT_PREFIX)),
        "telemetry 应记录空闲超时错误"
    );
}

/// 未见 `[DONE]` 前持续 `: keepalive`（含跨分片切开）与空分片：不得续命，仍按期触发空闲超时。
#[tokio::test]
async fn pre_done_keepalives_do_not_reset_idle_timeout() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("demo", telemetry.clone(), Some(failure.clone()), false);
    let stream = stream
        .with_idle_timeout(Duration::from_millis(65))
        .with_done_grace(Duration::from_secs(5));

    let sender = tokio::spawn(async move {
        let frames: &[&[u8]] = &[b": keep", b"alive\n\n", b"", b"   \r\n", b": ping\n\n"];
        for idx in 0..40 {
            if tx.send(StreamEvent::Chunk(frames[idx % frames.len()].to_vec())).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    });

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("未见 [DONE] 前的持续心跳不得无限续命空闲超时");
    sender.abort();

    assert!(output.contains(IDLE_TIMEOUT_PREFIX), "应下发空闲超时错误帧: {output}");
    assert!(output.ends_with("data: [DONE]\n\n"), "应以 [DONE] 收尾: {output}");
    let captured = failure.lock().unwrap().clone().expect("应记录失败槽位");
    assert_eq!(captured.status_code, 504);
    assert_eq!(captured.code.as_deref(), Some("upstream_timeout"));
}

/// WorkBuddy 空闲超时：记 504 `"timeout"`，命中 `stopped` 跳过分类 RPC 与账号冷却，
/// 且下发 `proxy_error` + `data: [DONE]\n\n`（不走无 `[DONE]` 的 502 `workbuddy_synthetic`）。
#[tokio::test]
async fn workbuddy_idle_timeout_records_504_without_classification_and_emits_done() {
    let telemetry = Arc::new(RequestTelemetry::new());
    telemetry.note_attempt(Some("wb-acc-1"), "wb-acc-1", "workbuddy");
    telemetry.note_attempt_started("workbuddy", "wb-acc-1");
    telemetry.note_upstream_model("deepseek-v4");

    let store = AccountStore::with_db(None);
    let owner = workbuddy::Owner::prepare(&store, "wb-acc-1", "deepseek-v4", telemetry.clone()).await;

    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("workbuddy", telemetry.clone(), Some(failure.clone()), false);
    let _keep_open = tx.clone();
    let stream = stream
        .with_workbuddy(Some(owner))
        .with_idle_timeout(Duration::from_millis(60))
        .with_done_grace(Duration::from_secs(5));

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"wb-start\"}}]}\n\n".to_vec(),
    ));

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("WorkBuddy 流静默应触发空闲超时");

    assert!(output.contains(IDLE_TIMEOUT_PREFIX), "应输出空闲超时文案: {output}");
    assert!(output.contains("\"type\":\"proxy_error\""), "应下发 proxy_error 而非 workbuddy_synthetic upstream_error: {output}");
    assert!(!output.contains("\"type\":\"upstream_error\""), "不应走 workbuddy_synthetic: {output}");
    assert!(output.ends_with("data: [DONE]\n\n"), "WorkBuddy 空闲超时必须补发 [DONE]: {output}");

    let captured = failure.lock().unwrap().clone().expect("应捕获 504 超时错误");
    assert_eq!(captured.status_code, 504);
    assert_eq!(captured.code.as_deref(), Some("timeout"));

    let snap = telemetry.snapshot();
    assert!(
        snap.error.as_deref().is_some_and(|msg| msg.starts_with(IDLE_TIMEOUT_PREFIX)),
        "telemetry 应记录超时错误: {:?}",
        snap.error
    );
    let attempt = snap.attempts_detail.first().expect("应有尝试明细");
    assert_eq!(attempt.status, Some(504));
    assert!(
        attempt.notice.is_none(),
        "504 timeout 应被 workbuddy_stream::stopped 识别并跳过分类器，不应出现分类缺失提示: {:?}",
        attempt.notice
    );
}

/// 正常 `StreamEvent::Done(Ok)`：在 `done_grace` 期间到达应零延迟立刻收尾。
#[tokio::test]
async fn normal_done_ok_finishes_immediately_without_waiting_for_done_grace() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, stream) = new_stream("demo", telemetry.clone(), None, false);
    let stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_secs(5));

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"fast\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
    ));
    let _ = tx.send(StreamEvent::Done(Ok(json!({}))));

    let started = Instant::now();
    let output = tokio::time::timeout(Duration::from_millis(500), drain(stream))
        .await
        .expect("正常 Done(Ok) 不应等待 done_grace");
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "正常收尾应接近零延迟: {:?}",
        started.elapsed()
    );
    assert!(output.contains("\"content\":\"fast\""));
    assert!(output.contains("data: [DONE]"));
    assert!(telemetry.snapshot().error.is_none());
}

/// `peek_initial_inband_error` 持续收到 `: keepalive`：仍按期触发 504 `upstream_timeout`，
/// 且 `response_started()` 保持 `false`。
#[tokio::test]
async fn peek_initial_inband_error_times_out_on_continuous_keepalives() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, stream) = new_stream("demo", telemetry.clone(), None, true);
    let mut stream = stream.with_idle_timeout(Duration::from_millis(65));

    let sender = tokio::spawn(async move {
        for _ in 0..40 {
            if tx.send(StreamEvent::Chunk(b": keepalive\n\n".to_vec())).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    });

    let err = tokio::time::timeout(Duration::from_millis(600), stream.peek_initial_inband_error())
        .await
        .expect("首帧预检持续心跳不得无限续命")
        .expect_err("应返回空闲超时错误");
    sender.abort();

    assert_eq!(err.status_code, 504);
    assert_eq!(err.code.as_deref(), Some("upstream_timeout"));
    assert!(err.message.starts_with(IDLE_TIMEOUT_PREFIX));
    let snap = telemetry.snapshot();
    assert!(
        snap.first_response_at.is_none() && snap.first_frame_at.is_none(),
        "预检超时不得提前标记首帧/响应已开始"
    );
}

/// `peek_initial_inband_error` 首帧即为独立 `data: [DONE]\n`：立即放行 `Ok(())` 并武装 `done_grace`。
#[tokio::test]
async fn peek_initial_inband_error_releases_immediately_on_standalone_done_and_arms_grace() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, stream) = new_stream("demo", telemetry.clone(), None, true);
    let _keep_open = tx.clone();
    let mut stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(60));

    let _ = tx.send(StreamEvent::Chunk(b"data: [DONE]\n".to_vec()));

    tokio::time::timeout(Duration::from_millis(300), stream.peek_initial_inband_error())
        .await
        .expect("首帧独立 [DONE] 应立刻放行")
        .expect("首帧独立 [DONE] 无错误时应返回 Ok");

    assert!(stream.done_sleep.is_some(), "放行后应已武装 done_sleep");
    assert!(stream.idle_sleep.is_none(), "收到 [DONE] 后应撤销 idle_sleep");

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("放行后若插件挂起，应由 done_grace 正常收口");
    assert_eq!(output, "data: [DONE]\n");
    assert!(telemetry.snapshot().error.is_none());
}

/// 背压下 `done_sleep` 到期时，应非阻塞排空已排队的 `StreamEvent::Done(Err)`，不得误记为 200 成功。
#[tokio::test]
async fn done_grace_expiry_drains_queued_done_err_under_backpressure() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("demo", telemetry.clone(), Some(failure.clone()), false);
    let mut stream = stream
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(40));

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
    ));

    // 先只消费第一块（含 [DONE]），触发 done_sleep 武装
    let first = stream
        .next()
        .await
        .expect("应产出首块")
        .expect("首块不应出错");
    assert!(String::from_utf8_lossy(&first).contains("data: [DONE]"));

    // 模拟消费者背压停顿：期间插件已经把 Done(Err) 塞进了队列，同时 done_sleep 已到期
    let _ = tx.send(StreamEvent::Done(Err(proto::WireError::with_code(
        "插件收尾校验失败",
        "runtime_post_check_failed",
    ))));
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 继续消费到流结束：必须排空已入队的 Done(Err)，不能静默按 200 成功收口
    let rest = drain(stream).await;
    assert!(
        !rest.contains("data: [DONE]"),
        "已下发过 [DONE] 后不再重复补发 [DONE]: {rest}"
    );
    let captured = failure
        .lock()
        .unwrap()
        .clone()
        .expect("背压下已排队的 Done(Err) 必须被捕获，不能误记成功");
    assert_eq!(captured.message, "插件收尾校验失败");
    assert_eq!(
        telemetry.snapshot().error.as_deref(),
        Some("插件收尾校验失败")
    );
}

/// 非流式请求（未启用 `with_idle_timeout`）：未见 `[DONE]` 静默不会被流空闲超时误切，
/// 但收到 `[DONE]` 后仍走 `done_grace` 及时收口，不白等非流式总超时。
#[tokio::test]
async fn non_streaming_skips_idle_timeout_but_still_uses_done_grace() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let (tx, stream) = new_stream("demo", telemetry.clone(), None, false);
    let mut stream = stream.with_done_grace(Duration::from_millis(50));

    // 未启用 idle_timeout：120ms 静默不应触发超时
    let wait = tokio::time::timeout(Duration::from_millis(120), stream.next()).await;
    assert!(wait.is_err(), "未启用 idle_timeout 时静默不应触发流空闲超时");

    // 之后送入正文与 [DONE] 并保持通道打开：应走 done_grace 正常收口
    let _keep_open = tx.clone();
    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"agg\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
    ));
    let output = tokio::time::timeout(Duration::from_millis(500), drain(stream))
        .await
        .expect("非流式内层流在 [DONE] 后仍应走 done_grace 正常收口");
    assert!(output.contains("\"content\":\"agg\""));
    assert!(output.contains("data: [DONE]"));
    assert!(telemetry.snapshot().error.is_none());
}

/// 背压下 `done_sleep` 到期时若队列里已有 WorkBuddy 错误帧：必须推入 pending 并进入
/// `workbuddy_tail` 结算，不得静默丢弃。
#[tokio::test]
async fn done_grace_expiry_drains_queued_workbuddy_error_frame_into_workbuddy_tail() {
    let telemetry = Arc::new(RequestTelemetry::new());
    telemetry.note_attempt(Some("wb-acc-2"), "wb-acc-2", "workbuddy");
    telemetry.note_attempt_started("workbuddy", "wb-acc-2");
    telemetry.note_upstream_model("deepseek-v4");

    let store = AccountStore::with_db(None);
    let owner = workbuddy::Owner::prepare(&store, "wb-acc-2", "deepseek-v4", telemetry.clone()).await;

    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("workbuddy", telemetry.clone(), Some(failure.clone()), false);
    let mut stream = stream
        .with_workbuddy(Some(owner))
        .with_idle_timeout(Duration::from_secs(5))
        .with_done_grace(Duration::from_millis(40));
    stream.usage.workbuddy = true;

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
    ));

    let first = stream
        .next()
        .await
        .expect("应产出首块")
        .expect("首块不应出错");
    assert!(String::from_utf8_lossy(&first).contains("data: [DONE]"));

    // 背压停顿期间插件写入 WorkBuddy 错误帧与控制终态，同时 done_sleep 已到期
    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"error\":{\"status\":502,\"message\":\"wb tail err\",\"type\":\"upstream_error\"}}\n\n"
            .to_vec(),
    ));
    let _ = tx.send(StreamEvent::Done(Ok(json!({}))));
    tokio::time::sleep(Duration::from_millis(80)).await;

    let rest = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("排空后进入 workbuddy_tail 应正常收尾");
    assert!(rest.contains("wb tail err"), "排空到的 WorkBuddy 错误帧必须下发，不能丢弃: {rest}");
    let captured = failure
        .lock()
        .unwrap()
        .clone()
        .expect("WorkBuddy 错误帧必须落入 failure 槽位");
    assert_eq!(captured.status_code, 502);
    assert_eq!(captured.message, "wb tail err");
}

/// `strict_provider` 空闲超时：按需补 `\n\n` 边界、记 504 `upstream_timeout` 并下发 strict 错误帧。
#[tokio::test]
async fn strict_provider_idle_timeout_pads_boundary_and_records_504_upstream_timeout() {
    let telemetry = Arc::new(RequestTelemetry::new());
    let failure: FailureSlot = Arc::new(Mutex::new(None));
    let (tx, stream) = new_stream("qwenwork", telemetry.clone(), Some(failure.clone()), false);
    let _keep_open = tx.clone();
    let stream = stream
        .with_idle_timeout(Duration::from_millis(60))
        .with_done_grace(Duration::from_secs(5));

    let _ = tx.send(StreamEvent::Chunk(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"partial".to_vec(),
    ));

    let output = tokio::time::timeout(Duration::from_millis(600), drain(stream))
        .await
        .expect("strict provider 静默超时应在设定窗口内收尾");
    assert!(
        output.contains("partial\n\ndata: {\"error\":"),
        "strict provider 半截帧后应补 \\n\\n 再下发错误帧: {output:?}"
    );
    let captured = failure
        .lock()
        .unwrap()
        .clone()
        .expect("strict provider 应记录 504 upstream_timeout");
    assert_eq!(captured.status_code, 504);
    assert_eq!(captured.code.as_deref(), Some("upstream_timeout"));
    assert!(telemetry.snapshot().error.is_some());
}
