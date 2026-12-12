use super::*;

#[test]
fn anthropic_skips_metadata_and_measures_real_decode_speed() {
    let mut tracker = StreamTimingTracker::new();
    // t=50ms: message_start & content_block_start(text) 都不算首字
    assert_eq!(
        tracker.feed_at(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
            1050,
        ),
        None
    );
    assert_eq!(
        tracker.feed_at(
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
            2000,
        ),
        None
    );
    assert_eq!(
        tracker.feed_at(
            b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            3000,
        ),
        None
    );
    // t=9000ms (相对开始 8s): 首个正文增量到达；之后 6 秒均匀输出 360 token
    assert_eq!(
        tracker.feed_at(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
            9000,
        ),
        Some(9000)
    );
    for step in 1..=60 {
        let at = 9000 + step * 100;
        assert_eq!(
            tracker.feed_at(
                b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" word\"}}\n\n",
                at,
            ),
            None
        );
    }
    // t=17000ms: 尾部结算等待 2 秒后才发 message_stop
    let _ = tracker.feed_at(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n", 17000);
    let summary = tracker.finish_at(17000);
    assert!(summary.is_stream);
    assert_eq!(summary.first_content_at, Some(9000));
    assert_eq!(summary.last_content_at, Some(15000));
    // 即使流式段 6s < 总用时 16s 的一半，也应精准算出 360 / 6s = 60 tok/s，并剔除尾部 2s
    let metrics = compute_decode_metrics(360, 0, 1000, Some(1000), 17000, "anthropic", &summary);
    assert_eq!(metrics, DecodeMetricsOutcome::exact(360, 6000));
}

#[test]
fn chat_skips_heartbeat_and_newline_keepalive_and_measures_real_decode_speed() {
    let mut tracker = StreamTimingTracker::new();
    assert_eq!(tracker.feed_at(b": waiting for tool validation\n\n", 1200), None);
    assert_eq!(
        tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            1500,
        ),
        None
    );
    assert_eq!(
        tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"\\n\"}}]}\n\n",
            1800,
        ),
        None
    );
    assert_eq!(
        tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            3000,
        ),
        Some(3000)
    );
    for step in 1..=20 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
            3000 + step * 100,
        );
    }
    let _ = tracker.feed_at(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"\\n\"}}]}\n\n",
        5900,
    );
    let _ = tracker.feed_at(
        b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":100}}\n\ndata: [DONE]\n\n",
        6000,
    );
    let summary = tracker.finish_at(6000);
    assert_eq!(summary.first_content_at, Some(3000));
    assert_eq!(summary.last_content_at, Some(5000));
    assert_eq!(
        compute_decode_metrics(100, 0, 1000, None, 6000, "chat_completions", &summary),
        DecodeMetricsOutcome::exact(100, 2000)
    );
}

#[test]
fn rejects_held_burst_after_long_wait() {
    let mut tracker = StreamTimingTracker::new();
    // 等待 8.2 秒后在 250ms 内一次性吐出 392 token（经典中转缓冲突发场景）
    assert_eq!(
        tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n", 9200),
        Some(9200)
    );
    let _ = tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"bcdef\"}}]}\n\n", 9450);
    let summary = tracker.finish_at(9500);
    assert_eq!(
        compute_decode_metrics(392, 0, 1000, Some(1000), 9500, "chat_completions", &summary),
        DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst)
    );
}

#[test]
fn rejects_held_burst_by_flow_share() {
    let mut tracker = StreamTimingTracker::new();
    // 首字很快到了，随后静默 4.8 秒，最后 200ms 倾泻 20 个大块
    assert_eq!(
        tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n", 1300),
        Some(1300)
    );
    for step in 0..20 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"}}]}\n\n",
            6100 + step * 10,
        );
    }
    let summary = tracker.finish_at(6400);
    assert_eq!(
        compute_decode_metrics(500, 0, 1000, Some(1000), 6400, "chat_completions", &summary),
        DecodeMetricsOutcome::empty(DecodeStatus::UpstreamBurst)
    );
}

#[test]
fn moderate_pause_between_segments_becomes_estimated_instead_of_dropped() {
    let mut tracker = StreamTimingTracker::new();
    // 先输出一小段，中间停顿 2.1 秒，随后在 400ms 内流出主体内容（流出跨度 375ms / 2500ms = 15%，落入估算区间）
    assert_eq!(
        tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n", 1500),
        Some(1500)
    );
    for step in 0..8 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"}}]}\n\n",
            3650 + step * 50,
        );
    }
    let summary = tracker.finish_at(4100);
    assert_eq!(
        compute_decode_metrics(500, 0, 1000, Some(1000), 4100, "chat_completions", &summary),
        DecodeMetricsOutcome::estimated(500, 2500)
    );
}

#[test]
fn responses_excludes_reasoning_tokens_and_measures_answer() {
    let mut tracker = StreamTimingTracker::new();
    assert_eq!(
        tracker.feed_at(
            b"event: response.created\ndata: {\"type\":\"response.created\"}\n\n",
            1100,
        ),
        None
    );
    assert_eq!(
        tracker.feed_at(
            b"event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking\"}\n\n",
            4000,
        ),
        Some(4000)
    );
    for step in 0..=40 {
        let _ = tracker.feed_at(
            b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ans \"}\n\n",
            8000 + step * 100,
        );
    }
    let summary = tracker.finish_at(12100);
    // 总输出 1500（其中思考 1200，正文 300），正文在 8000..12000ms (4s) 流出 → 75 tok/s
    assert_eq!(
        compute_decode_metrics(1500, 1200, 1000, Some(1000), 12100, "responses", &summary),
        DecodeMetricsOutcome::exact(300, 4000)
    );
}

#[test]
fn tool_calls_after_brief_reasoning_measure_speed_accurately() {
    let mut tracker = StreamTimingTracker::new();
    // 简短思考 (< 200ms) 后直接流式调用工具（没有普通文本正文）
    assert_eq!(
        tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"check file\"}}]}\n\n",
            2000,
        ),
        Some(2000)
    );
    for step in 0..=20 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"arg\"}}]}}]}\n\n",
            2100 + step * 100,
        );
    }
    let summary = tracker.finish_at(4200);
    // 思考 20 token，工具调用 500 token，持续 2100..4100ms (2s)
    assert_eq!(
        compute_decode_metrics(520, 20, 1000, Some(1000), 4200, "chat_completions", &summary),
        DecodeMetricsOutcome::exact(500, 2000)
    );
}

#[test]
fn redacted_thinking_without_reasoning_split_returns_hidden_reasoning() {
    let mut tracker = StreamTimingTracker::new();
    let _ = tracker.feed_at(
        b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"redacted_thinking\"}}\n\n",
        5000,
    );
    for step in 0..=15 {
        let _ = tracker.feed_at(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok \"}}\n\n",
            6000 + step * 100,
        );
    }
    let summary = tracker.finish_at(7600);
    assert!(summary.reasoning_hidden);
    assert_eq!(
        compute_decode_metrics(2000, 0, 1000, Some(1000), 7600, "anthropic", &summary),
        DecodeMetricsOutcome::empty(DecodeStatus::HiddenReasoning)
    );
}

#[test]
fn plain_json_is_marked_non_stream() {
    let mut tracker = StreamTimingTracker::new();
    assert_eq!(tracker.feed_at(b"{\"choices\":[{\"message\":{\"content\":\"hi\"}}]}", 1500), None);
    let summary = tracker.finish_at(1500);
    assert!(!summary.is_stream);
    assert_eq!(
        compute_decode_metrics(200, 0, 1000, Some(1000), 1500, "chat_completions", &summary),
        DecodeMetricsOutcome::empty(DecodeStatus::NonStream)
    );
}

#[test]
fn tiny_output_is_classified_as_too_short() {
    let mut tracker = StreamTimingTracker::new();
    assert_eq!(
        tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n", 1200),
        Some(1200)
    );
    let _ = tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"content\":\"!\"}}]}\n\n", 1500);
    let summary = tracker.finish_at(1600);
    assert_eq!(
        compute_decode_metrics(5, 0, 1000, Some(1000), 1600, "chat_completions", &summary),
        DecodeMetricsOutcome::empty(DecodeStatus::TooShort)
    );
}

#[test]
fn failover_attempt_start_prevents_false_burst_rejection() {
    let mut tracker = StreamTimingTracker::new();
    // 第一轮尝试在 1000ms 发起并耗时 10s 失败，第二轮在 11000ms 发起，
    // 11300ms 出首字，700ms 内稳定输出 50 token → 真实等待仅 300ms，应正常测出速度。
    for step in 0..=7 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"tok\"}}]}\n\n",
            11300 + step * 100,
        );
    }
    let summary = tracker.finish_at(12100);
    assert_eq!(
        compute_decode_metrics(50, 0, 1000, Some(11000), 12100, "chat_completions", &summary),
        DecodeMetricsOutcome::exact(50, 700)
    );
}

#[test]
fn allows_short_normal_decode_after_long_prefill_wait() {
    // 场景 1：大上下文等待 6s 后，700ms 内流式输出 154 token (220 tok/s) → 正常测速
    let mut tracker = StreamTimingTracker::new();
    for step in 0..=7 {
        let _ = tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"word \"}}]}\n\n",
            7000 + step * 100,
        );
    }
    let summary = tracker.finish_at(7750);
    assert_eq!(
        compute_decode_metrics(154, 0, 1000, Some(1000), 7750, "chat_completions", &summary),
        DecodeMetricsOutcome::exact(154, 700)
    );

    // 场景 2：大上下文等待 10s 后，300ms 内流式输出 120 token (400 tok/s) → 较短窗口标为估算
    let mut short_tracker = StreamTimingTracker::new();
    for step in 0..=3 {
        let _ = short_tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"tok\"}}]}\n\n",
            11000 + step * 100,
        );
    }
    let short_summary = short_tracker.finish_at(11350);
    assert_eq!(
        compute_decode_metrics(120, 0, 1000, Some(1000), 11350, "chat_completions", &short_summary),
        DecodeMetricsOutcome::estimated(120, 300)
    );
}

#[test]
fn gemini_paced_visible_reasoning_with_single_tool_call_measures_full_stream() {
    let mut tracker = StreamTimingTracker::new();
    // 持续 5 秒流式输出思考分片，最后单帧返回一个 functionCall
    for step in 0..=25 {
        let _ = tracker.feed_at(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"plan \"}]}}]}\n\n",
            6000 + step * 200,
        );
    }
    let _ = tracker.feed_at(
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a.rs\"}}}]}}]}\n\n",
        11100,
    );
    let summary = tracker.finish_at(11200);
    // 总输出 1020（思考 950 + 工具调用 70），完整吐字窗口 6000..11100ms (5.1s) → 200 tok/s
    assert_eq!(
        compute_decode_metrics(1020, 950, 1000, Some(1000), 11200, "gemini", &summary),
        DecodeMetricsOutcome::exact(1020, 5100)
    );
}

#[test]
fn gemini_without_visible_thought_chunks_still_excludes_reasoning_tokens() {
    let mut tracker = StreamTimingTracker::new();
    // 未返回思考分片，仅正文在 8000..10000ms (2s) 流出
    for step in 0..=20 {
        let _ = tracker.feed_at(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ans \"}]}}]}\n\n",
            8000 + step * 100,
        );
    }
    let summary = tracker.finish_at(10100);
    // 总输出 1500（隐藏思考 1200 + 正文 300），应仅按正文 300 / 2s 计算
    assert_eq!(
        compute_decode_metrics(1500, 1200, 1000, Some(1000), 10100, "gemini", &summary),
        DecodeMetricsOutcome::exact(300, 2000)
    );
}
