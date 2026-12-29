use super::*;
use serde_json::json;

#[test]
fn cooling_account_does_not_count_as_spare_capacity() {
    let now = 1_000_000_i64;
    let keys = rotate::CooldownKeys::new("m");
    let counts = HashMap::from([("busy".to_string(), 1usize)]);
    let rpm = HashMap::new();
    let accounts = vec![
        json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        json!({"id": "cool", "enabled": true, "hasCredentials": true, "maxConcurrent": 1,
            "routingCooldowns": {"@account": {"resetAt": now + 15_000}}}),
    ];
    let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
    assert!(summary.all_busy);
    assert!(summary.any_concurrency_busy);
    assert!(!summary.any_rpm_busy);
}

#[test]
fn breaker_account_does_not_count_as_spare_capacity() {
    let now = 1_000_000_i64;
    let keys = rotate::CooldownKeys::new("m");
    let counts = HashMap::from([("busy".to_string(), 1usize)]);
    let rpm = HashMap::new();
    let accounts = vec![
        json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        json!({"id": "broken", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
    ];
    let open = HashSet::from(["broken".to_string()]);
    let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &open);
    assert!(summary.all_busy);
    assert!(summary.any_concurrency_busy);
}

#[test]
fn account_with_free_slot_is_not_busy() {
    let now = 1_000_000_i64;
    let keys = rotate::CooldownKeys::new("m");
    let counts = HashMap::from([("busy".to_string(), 1usize)]);
    let rpm = HashMap::new();
    let accounts = vec![
        json!({"id": "busy", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
        json!({"id": "free", "enabled": true, "hasCredentials": true, "maxConcurrent": 1}),
    ];
    let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
    assert!(!summary.all_busy);
}

#[test]
fn rpm_limited_account_reports_earliest_release_and_wait_budget() {
    let now = 1_000_000_i64;
    let keys = rotate::CooldownKeys::new("m");
    let counts = HashMap::new();
    let t1 = std::time::Instant::now() + Duration::from_secs(20);
    let t2 = std::time::Instant::now() + Duration::from_secs(5);
    let rpm = HashMap::from([("a".to_string(), (2usize, t1)), ("b".to_string(), (1usize, t2))]);
    let accounts = vec![
        json!({"id": "a", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
        json!({"id": "b", "enabled": true, "hasCredentials": true, "maxRpm": 1, "rpmWaitSeconds": 45}),
    ];
    let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
    assert!(summary.all_busy);
    assert!(!summary.any_concurrency_busy);
    assert!(summary.any_rpm_busy);
    assert_eq!(summary.max_rpm_wait_seconds, 45);
    assert_eq!(summary.earliest_rpm_release, Some(t2));
}

#[test]
fn rpm_limited_with_another_free_account_is_not_all_busy() {
    let now = 1_000_000_i64;
    let keys = rotate::CooldownKeys::new("m");
    let counts = HashMap::new();
    let t1 = std::time::Instant::now() + Duration::from_secs(10);
    let rpm = HashMap::from([("a".to_string(), (2usize, t1))]);
    let accounts = vec![
        json!({"id": "a", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
        json!({"id": "b", "enabled": true, "hasCredentials": true, "maxRpm": 2, "rpmWaitSeconds": 30}),
    ];
    let summary = inspect_busy(&accounts, &counts, &rpm, &[], &keys, now, &Default::default());
    assert!(!summary.all_busy);
}

fn test_service_with_window(
    name: &str,
    window: Duration,
) -> (
    crate::server::db::test_temp::TempDb,
    UpstreamService,
) {
    let (db, guard) = crate::server::db::test_temp::TempDb::open(name);
    crate::server::config::init(Some(db.clone()));
    let store = crate::server::core::account_store::AccountStore::with_db(Some(db));
    let auth = crate::server::core::auth::AuthService::new(store.clone());
    let service = UpstreamService::new(store, auth)
        .with_rate_limiter(super::super::rate_limiter::AccountRateLimiter::with_window(window));
    (guard, service)
}

const TEST_CUSTOM_PROVIDER: &str = "custom-rpm-test";

fn add_rpm_account(
    service: &UpstreamService,
    uid: &str,
    max_rpm: u64,
    wait_secs: u64,
) -> String {
    let created = service
        .store
        .add_custom_account(
            TEST_CUSTOM_PROVIDER,
            &json!({ "noAuth": true }),
            Some(uid),
        )
        .expect("测试账号创建失败");
    let id = created.account["id"].as_str().expect("账号应带 id").to_string();
    service
        .store
        .update_account(&id, &json!({ "maxRpm": max_rpm, "rpmWaitSeconds": wait_secs }))
        .expect("更新 RPM 设置失败");
    id
}

fn add_conc_account(service: &UpstreamService, uid: &str, max_concurrent: u64) -> String {
    let created = service
        .store
        .add_custom_account(TEST_CUSTOM_PROVIDER, &json!({ "noAuth": true }), Some(uid))
        .expect("测试账号创建失败");
    let id = created.account["id"].as_str().expect("账号应带 id").to_string();
    service
        .store
        .update_account(&id, &json!({ "maxConcurrent": max_concurrent }))
        .expect("更新并发上限失败");
    id
}

async fn wait_for_queue_len(service: &UpstreamService, expected: usize) {
    for _ in 0..100 {
        if service.account_queue().len() >= expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "等待排队人数达到 {} 超时，当前={}",
        expected,
        service.account_queue().len()
    );
}

#[test]
fn rpm_wait_queues_until_window_releases_and_records_notice() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rpm_wait_queues_until_window_releases_and_records_notice"
        ),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-wait-queue", Duration::from_millis(120));
                let acc_id = add_rpm_account(&service, "rpm-wait-1", 2, 5);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                for _ in 0..2 {
                    let mut conn = ConnectionGuard::new(service.connections());
                    let tel = Arc::new(RequestTelemetry::new());
                    let target = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn, &tel)
                        .await
                        .expect("前 2 次请求应立即放行");
                    assert_eq!(target.account_id.as_deref(), Some(acc_id.as_str()));
                }

                let started = std::time::Instant::now();
                let mut conn = ConnectionGuard::new(service.connections());
                let tel = Arc::new(RequestTelemetry::new());
                let target = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn, &tel)
                    .await
                    .expect("滑窗释放后第 3 次请求应排队成功");
                let elapsed = started.elapsed();
                assert_eq!(target.account_id.as_deref(), Some(acc_id.as_str()));
                assert!(elapsed >= Duration::from_millis(90), "应实际等待滑窗释放，实际耗时={elapsed:?}");
                let wait_ms = target
                    .decision
                    .as_ref()
                    .and_then(|d| d.get("localQueueWaitMs"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                assert!(wait_ms > 0, "路由决策快照应记录本地排队耗时");
                let notice = tel.take_pending_queue_notice().unwrap_or_default();
                assert!(notice.contains("RPM"), "尝试提示应说明本地 RPM 排队，实际：{notice}");
            });
        },
    );
}

#[test]
fn rpm_zero_wait_rejects_immediately_with_429_without_cooling_down() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rpm_zero_wait_rejects_immediately_with_429_without_cooling_down"
        ),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-zero-wait", Duration::from_secs(30));
                let acc_id = add_rpm_account(&service, "rpm-zero-1", 1, 0);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应立即放行");
                drop(conn1);

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let tel2 = Arc::new(RequestTelemetry::new());
                let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .err()
                    .expect("wait=0 时超速应立即返回 429");
                assert_eq!(err.status_code, 429);
                assert_eq!(err.code.as_deref(), Some("account_rate_limited"));
                assert!(started.elapsed() < Duration::from_millis(500), "wait=0 不应阻塞等待");
                let saved = service.store.route_account(&acc_id).expect("账号应存在");
                assert!(saved.get("rateLimits").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
                assert!(saved.get("routingCooldowns").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
            });
        },
    );
}

#[test]
fn rpm_switches_to_spare_account_before_queuing() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rpm_switches_to_spare_account_before_queuing"
        ),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-multi-switch", Duration::from_secs(30));
                let acc_a = add_rpm_account(&service, "rpm-a", 1, 5);
                let acc_b = add_rpm_account(&service, "rpm-b", 1, 5);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                let t1 = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应选中账号 A");
                assert_eq!(t1.account_id.as_deref(), Some(acc_a.as_str()));

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let tel2 = Arc::new(RequestTelemetry::new());
                let t2 = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .expect("A 满额后第 2 次应立即切换到有配额的 B");
                assert_eq!(t2.account_id.as_deref(), Some(acc_b.as_str()));
                assert!(started.elapsed() < Duration::from_millis(500), "有空闲账号时不应排队等待");
            });
        },
    );
}

#[test]
fn rpm_queue_cancellation_exits_promptly_without_consuming_quota() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rpm_queue_cancellation_exits_promptly_without_consuming_quota"
        ),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) = test_service_with_window("rpm-cancel", Duration::from_secs(10));
                let acc_id = add_rpm_account(&service, "rpm-cancel-1", 1, 10);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request("test-model", &service.store, &json!({}), None, true)
                    .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应放行");
                drop(conn1);

                let tel2 = Arc::new(RequestTelemetry::new());
                let cancel = Arc::new(cancellation::CancelToken::new());
                tel2.set_cancel_token(cancel.clone());
                let cancel_trigger = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    cancel_trigger.cancel();
                });

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .err()
                    .expect("排队中被取消应返回取消错误");
                assert_eq!(err.status_code, cancellation::MANUAL_TERMINATED_STATUS as i32);
                assert_eq!(err.message, cancellation::MANUAL_TERMINATED);
                assert!(started.elapsed() < Duration::from_secs(1), "取消后应立即退出排队");
                assert_eq!(service.rate_limiter().used_snapshot().get(&acc_id).copied(), Some(1));
            });
        },
    );
}

#[test]
fn rpm_wait_timeout_returns_429_with_retry_after_without_cooling_down() {
    crate::test_support::isolated(
        concat!(
            module_path!(),
            "::rpm_wait_timeout_returns_429_with_retry_after_without_cooling_down"
        ),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) =
                    test_service_with_window("rpm-wait-timeout", Duration::from_secs(30));
                let acc_id = add_rpm_account(&service, "rpm-timeout-1", 1, 1);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request(
                    "test-model",
                    &service.store,
                    &json!({}),
                    None,
                    true,
                )
                .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::new());
                select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("第 1 次应立即放行");
                drop(conn1);

                let started = std::time::Instant::now();
                let mut conn2 = ConnectionGuard::new(service.connections());
                let tel2 = Arc::new(RequestTelemetry::new());
                let err = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn2, &tel2)
                    .await
                    .err()
                    .expect("超过最长等待时间后应返回 429");
                let elapsed = started.elapsed();
                assert_eq!(err.status_code, 429);
                assert_eq!(err.code.as_deref(), Some("account_rate_limited"));
                assert!(err.retry_after_secs.unwrap_or(0) >= 1, "应附带 Retry-After");
                assert!(elapsed >= Duration::from_millis(900), "应实际等待约 1s，实际={elapsed:?}");
                assert!(elapsed < Duration::from_secs(3), "不应超过等待上限太久，实际={elapsed:?}");
                let saved = service.store.route_account(&acc_id).expect("账号应存在");
                assert!(saved.get("rateLimits").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
                assert!(saved.get("routingCooldowns").and_then(Value::as_object).is_none_or(|m| m.is_empty()));
            });
        },
    );
}

#[test]
fn concurrency_queue_is_strictly_fifo_and_blocks_line_jumping() {
    crate::test_support::isolated(
        concat!(module_path!(), "::concurrency_queue_is_strictly_fifo_and_blocks_line_jumping"),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) =
                    test_service_with_window("conc-fifo", Duration::from_secs(60));
                assert!(crate::server::config::set_queue(crate::server::config::QueuePatch {
                    account_wait_seconds: Some(10),
                    account_max_requests: Some(16),
                    ..Default::default()
                }));
                let acc_id = add_conc_account(&service, "fifo-1", 1);
                let providers = [TEST_CUSTOM_PROVIDER];
                let keys = rotate::CooldownKeys::new("test-model");
                let routing_ctx = RequestRouting::capture_request(
                    "test-model",
                    &service.store,
                    &json!({}),
                    None,
                    true,
                )
                .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::with_id());
                let t1 = select(&service, &providers, &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("R1 应立即放行");
                assert_eq!(t1.account_id.as_deref(), Some(acc_id.as_str()));

                let order = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
                let mut handles = Vec::new();
                let mut req_ids = Vec::new();

                for idx in 2..=4usize {
                    let svc = service.clone();
                    let ctx = routing_ctx.clone();
                    let order_ref = order.clone();
                    let tel = Arc::new(RequestTelemetry::with_id());
                    req_ids.push(tel.id());
                    handles.push(tokio::spawn(async move {
                        let mut conn = ConnectionGuard::new(svc.connections());
                        let keys = rotate::CooldownKeys::new("test-model");
                        let target = select(
                            &svc,
                            &[TEST_CUSTOM_PROVIDER],
                            &keys,
                            &[],
                            None,
                            "",
                            &ctx,
                            None,
                            &mut conn,
                            &tel,
                        )
                        .await
                        .expect("排队请求应按序放行");
                        order_ref.lock().unwrap().push(idx);
                        let wait_ms = target
                            .decision
                            .as_ref()
                            .and_then(|d| d.get("localQueueWaitMs"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        assert!(wait_ms > 0, "排队后应记录 localQueueWaitMs");
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        drop(conn);
                    }));
                    wait_for_queue_len(&service, idx - 1).await;
                }

                let live2 = super::super::account_queue::live_queue_state(&req_ids[0]).expect("R2 应在队列中");
                let live3 = super::super::account_queue::live_queue_state(&req_ids[1]).expect("R3 应在队列中");
                let live4 = super::super::account_queue::live_queue_state(&req_ids[2]).expect("R4 应在队列中");
                assert_eq!((live2.position, live2.total), (1, 3));
                assert_eq!((live3.position, live3.total), (2, 3));
                assert_eq!((live4.position, live4.total), (3, 3));

                drop(conn1);
                let svc5 = service.clone();
                let ctx5 = routing_ctx.clone();
                let order5 = order.clone();
                let h5 = tokio::spawn(async move {
                    let mut conn = ConnectionGuard::new(svc5.connections());
                    let tel = Arc::new(RequestTelemetry::with_id());
                    let keys = rotate::CooldownKeys::new("test-model");
                    select(&svc5, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &ctx5, None, &mut conn, &tel)
                        .await
                        .expect("R5 也应最终放行");
                    order5.lock().unwrap().push(5);
                    drop(conn);
                });
                handles.push(h5);

                for h in handles {
                    h.await.expect("任务不应 panic");
                }
                assert_eq!(*order.lock().unwrap(), vec![2, 3, 4, 5], "必须严格按 FIFO 顺序放行，禁止空降插队");
                assert_eq!(service.account_queue().len(), 0);
            });
        },
    );
}

#[test]
fn concurrency_queue_max_requests_and_disabled_reject_with_503() {
    crate::test_support::isolated(
        concat!(module_path!(), "::concurrency_queue_max_requests_and_disabled_reject_with_503"),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) =
                    test_service_with_window("conc-max-queue", Duration::from_secs(60));
                assert!(crate::server::config::set_queue(crate::server::config::QueuePatch {
                    account_wait_seconds: Some(10),
                    account_max_requests: Some(1),
                    ..Default::default()
                }));
                let _acc = add_conc_account(&service, "cap-1", 1);
                let routing_ctx = RequestRouting::capture_request(
                    "test-model",
                    &service.store,
                    &json!({}),
                    None,
                    true,
                )
                .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::with_id());
                let keys = rotate::CooldownKeys::new("test-model");
                select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("R1 应放行");

                let svc2 = service.clone();
                let ctx2 = routing_ctx.clone();
                let h2 = tokio::spawn(async move {
                    let mut conn = ConnectionGuard::new(svc2.connections());
                    let tel = Arc::new(RequestTelemetry::with_id());
                    let keys = rotate::CooldownKeys::new("test-model");
                    select(&svc2, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &ctx2, None, &mut conn, &tel).await
                });
                wait_for_queue_len(&service, 1).await;

                let mut conn3 = ConnectionGuard::new(service.connections());
                let tel3 = Arc::new(RequestTelemetry::with_id());
                let err3 = select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut conn3, &tel3)
                    .await
                    .err()
                    .expect("超出最大排队数应被拒绝");
                assert_eq!(err3.status_code, 503);
                assert_eq!(err3.code.as_deref(), Some("account_queue_full"));
                assert!(err3.retry_after_secs.unwrap_or(0) >= 1);

                drop(conn1);
                h2.await.expect("R2 任务结束").expect("R2 应成功放行");

                crate::server::config::set_queue(crate::server::config::QueuePatch {
                    account_max_requests: Some(0),
                    ..Default::default()
                });
                let mut hold = ConnectionGuard::new(service.connections());
                select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut hold, &tel1)
                    .await
                    .expect("占位应成功");
                let mut conn4 = ConnectionGuard::new(service.connections());
                let err4 = select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut conn4, &tel3)
                    .await
                    .err()
                    .expect("关闭排队时满载应直接拒绝");
                assert_eq!(err4.status_code, 503);
                assert_eq!(err4.code.as_deref(), Some("account_busy"));
                drop(hold);
            });
        },
    );
}

#[test]
fn concurrency_queue_drop_unblocks_next_and_infinite_wait_exits_on_shutdown() {
    crate::test_support::isolated(
        concat!(module_path!(), "::concurrency_queue_drop_unblocks_next_and_infinite_wait_exits_on_shutdown"),
        || {
            crate::test_support::runtime().block_on(async {
                let shutdown = tokio_util::sync::CancellationToken::new();
                let (_guard, base_service) =
                    test_service_with_window("conc-drop-shutdown", Duration::from_secs(60));
                assert!(crate::server::config::set_queue(crate::server::config::QueuePatch {
                    account_wait_seconds: Some(0),
                    account_max_requests: Some(16),
                    ..Default::default()
                }));
                let service = base_service.with_shutdown(shutdown.clone());
                let _acc = add_conc_account(&service, "drop-1", 1);
                let routing_ctx = RequestRouting::capture_request(
                    "test-model",
                    &service.store,
                    &json!({}),
                    None,
                    true,
                )
                .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::with_id());
                let keys = rotate::CooldownKeys::new("test-model");
                select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("R1 应放行");

                let svc2 = service.clone();
                let ctx2 = routing_ctx.clone();
                let h2 = tokio::spawn(async move {
                    let mut conn = ConnectionGuard::new(svc2.connections());
                    let tel = Arc::new(RequestTelemetry::with_id());
                    let keys = rotate::CooldownKeys::new("test-model");
                    let _ = select(&svc2, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &ctx2, None, &mut conn, &tel).await;
                });
                wait_for_queue_len(&service, 1).await;

                let svc3 = service.clone();
                let ctx3 = routing_ctx.clone();
                let tel3 = Arc::new(RequestTelemetry::with_id());
                let req3_id = tel3.id();
                let h3 = tokio::spawn(async move {
                    let mut conn = ConnectionGuard::new(svc3.connections());
                    let keys = rotate::CooldownKeys::new("test-model");
                    select(&svc3, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &ctx3, None, &mut conn, &tel3).await
                });
                wait_for_queue_len(&service, 2).await;

                h2.abort();
                let _ = h2.await;
                for _ in 0..50 {
                    if service.account_queue().len() == 1 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(service.account_queue().len(), 1);
                let live3 = super::super::account_queue::live_queue_state(&req3_id).expect("R3 应在队列中");
                assert_eq!((live3.position, live3.total), (1, 1));

                shutdown.cancel();
                let err3 = h3.await.expect("R3 任务结束").err().expect("停机时应退出排队");
                assert_eq!(err3.status_code, 503);
                assert_eq!(err3.code.as_deref(), Some("gateway_shutting_down"));
                assert_eq!(service.account_queue().len(), 0);
                drop(conn1);
            });
        },
    );
}

#[test]
fn concurrency_queue_avoids_head_of_line_blocking_for_other_free_account() {
    crate::test_support::isolated(
        concat!(module_path!(), "::concurrency_queue_avoids_head_of_line_blocking_for_other_free_account"),
        || {
            crate::test_support::runtime().block_on(async {
                let (_guard, service) =
                    test_service_with_window("conc-no-hol", Duration::from_secs(60));
                assert!(crate::server::config::set_queue(crate::server::config::QueuePatch {
                    account_wait_seconds: Some(10),
                    account_max_requests: Some(16),
                    ..Default::default()
                }));
                let acc_a = add_conc_account(&service, "hol-a", 1);
                let acc_b = add_conc_account(&service, "hol-b", 1);
                let routing_ctx = RequestRouting::capture_request(
                    "test-model",
                    &service.store,
                    &json!({}),
                    None,
                    true,
                )
                .expect("构造路由上下文失败");

                let mut conn1 = ConnectionGuard::new(service.connections());
                let tel1 = Arc::new(RequestTelemetry::with_id());
                let keys = rotate::CooldownKeys::new("test-model");
                let t1 = select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], Some(&acc_a), "", &routing_ctx, None, &mut conn1, &tel1)
                    .await
                    .expect("R1 应占住 A");
                assert_eq!(t1.account_id.as_deref(), Some(acc_a.as_str()));

                let svc2 = service.clone();
                let ctx2 = routing_ctx.clone();
                let acc_a_clone = acc_a.clone();
                let h2 = tokio::spawn(async move {
                    let mut conn = ConnectionGuard::new(svc2.connections());
                    let tel = Arc::new(RequestTelemetry::with_id());
                    let keys = rotate::CooldownKeys::new("test-model");
                    select(&svc2, &[TEST_CUSTOM_PROVIDER], &keys, &[], Some(&acc_a_clone), "", &ctx2, None, &mut conn, &tel).await
                });
                wait_for_queue_len(&service, 1).await;

                let started = std::time::Instant::now();
                let mut conn3 = ConnectionGuard::new(service.connections());
                let tel3 = Arc::new(RequestTelemetry::with_id());
                let t3 = select(&service, &[TEST_CUSTOM_PROVIDER], &keys, &[], None, "", &routing_ctx, None, &mut conn3, &tel3)
                    .await
                    .expect("R3 应直接拿到空闲账号 B");
                assert_eq!(t3.account_id.as_deref(), Some(acc_b.as_str()));
                assert!(started.elapsed() < Duration::from_millis(500));

                drop(conn1);
                let t2 = h2.await.expect("R2 任务结束").expect("R2 应获得释放后的 A");
                assert_eq!(t2.account_id.as_deref(), Some(acc_a.as_str()));
                drop(conn3);
            });
        },
    );
}

#[test]
fn stale_sweep_exempts_active_long_queued_request() {
    crate::test_support::isolated(
        concat!(module_path!(), "::stale_sweep_exempts_active_long_queued_request"),
        || {
            let (db, _guard) = crate::server::db::test_temp::TempDb::open("stale-sweep-exempt");
            let stats = crate::server::request_stats::RequestStats::with_db(Some(db), || {
                crate::server::request_stats::Retention {
                    request_days: 30,
                    request_count: 1000,
                    daily_days: 30,
                    request_log_enabled: true,
                }
            });
            let old_ts = crate::server::logging::now_ms() - 2 * 60 * 60 * 1000;
            let source = crate::server::request_stats::RequestSource::default();
            let active_id = "req-active-long-queue-1143";
            let orphan_id = "req-orphan-stale-1143";

            let _token = cancellation::register(active_id).expect("应成功登记活跃请求");
            stats.record_started(active_id, old_ts, "m", "m", "", "chat_completions", &source, false);
            stats.record_started(orphan_id, old_ts, "m", "m", "", "chat_completions", &source, false);
            stats.sweep_stale_running();

            let active_row = stats
                .request_detail(None, Some(active_id), None)
                .expect("活跃长排队行应保留");
            assert_eq!(active_row["status"], 0, "活跃排队中的请求超过 1 小时也不得被僵尸清理误标为 408");
            let orphan_row = stats
                .request_detail(None, Some(orphan_id), None)
                .expect("孤儿陈旧行应被收尾");
            assert_eq!(orphan_row["status"], 408, "未登记活跃表的真实僵尸行仍应照常清理");

            cancellation::unregister(active_id);
        },
    );
}
