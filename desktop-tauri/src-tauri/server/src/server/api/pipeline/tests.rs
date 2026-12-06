use std::sync::{atomic::AtomicBool, Arc};

use serde_json::json;

use crate::server::ServerState;
use crate::server::config;
use crate::server::core::{
    account_store::AccountStore, auth::AuthService, auto_checkin::AutoCheckin,
    billing::BillingService, login::LoginService, update::UpdateManager,
    upstream::UpstreamService,
};
use crate::server::db::Db;
use crate::server::request_stats::{RequestStats, Retention};

use super::{terminal, RecordContext, RecordingStream, TerminalFrames, TerminalScan};

mod recording;

const UNSPACED_DONE: &str = "data:[DONE]\n\n";
const SPACED_DONE: &str = "data: [DONE]\n\n";
const OLD_CHAT: TerminalFrames = &[b"data: [DONE]\n\n"];
const LAST_CHUNK: &str = r#"data: {"id":"c1","choices":[{"index":0,"finish_reason":"stop"}],"usage":{"prompt_tokens":71476}}"#;

fn seen_after(frames: TerminalFrames, chunks: &[&str]) -> bool {
    let mut scan = TerminalScan::new(frames);
    for chunk in chunks {
        scan.push(chunk.as_bytes());
    }
    scan.seen
}

fn longest(frames: TerminalFrames) -> usize {
    frames.iter().map(|frame| frame.len()).max().unwrap_or(0)
}

#[test]
fn unspaced_done_counts_as_terminal() {
    assert!(seen_after(terminal::CHAT, &[LAST_CHUNK, UNSPACED_DONE]));
    assert!(!seen_after(OLD_CHAT, &[LAST_CHUNK, UNSPACED_DONE]));
}

#[test]
fn spaced_done_still_counts() {
    assert!(seen_after(terminal::CHAT, &[LAST_CHUNK, SPACED_DONE]));
    assert!(seen_after(OLD_CHAT, &[LAST_CHUNK, SPACED_DONE]));
}

#[test]
fn crlf_line_endings_count() {
    assert!(seen_after(terminal::CHAT, &["data: [DONE]\r\n\r\n"]));
    assert!(seen_after(terminal::CHAT, &["data:[DONE]\r\n\r\n"]));
}

#[test]
fn only_a_whole_frame_counts_when_chunks_split() {
    assert!(seen_after(
        terminal::CHAT,
        &[LAST_CHUNK, "\n\ndata:[DON", "E]\n\n"]
    ));
    assert!(seen_after(terminal::CHAT, &["\n\ndata:[DON", "E]\n\n"]));
    assert!(seen_after(terminal::CHAT, &["data:[DONE]", "\n"]));
    assert!(!seen_after(terminal::CHAT, &["data:[DON", "E]"]));
}

#[test]
fn done_echoed_inside_content_is_not_a_terminal_frame() {
    let echoed = "data: {\"content\":\"示例：data: [DONE]\\n\\n 就是结束标记\"}\n\n";
    assert!(!seen_after(terminal::CHAT, &[echoed]));
    let unspaced = "data: {\"content\":\"示例：data:[DONE] 就是结束标记\"}\n\n";
    assert!(!seen_after(terminal::CHAT, &[unspaced]));
    assert!(!seen_after(
        terminal::CHAT,
        &["data:[DONE", "\", \"x\":1}", "\n"]
    ));
}

#[test]
fn scan_window_stays_bounded() {
    for frames in [terminal::CHAT, terminal::RESPONSES, terminal::ANTHROPIC] {
        let mut scan = TerminalScan::new(frames);
        for _ in 0..2000 {
            assert!(!scan.push("data: {\"content\":\"很长的一段回答内容\"}\n\n".as_bytes()));
        }
        assert!(scan.window.len() <= longest(frames).saturating_sub(1));
    }
}

#[test]
fn other_entries_keep_their_own_frames() {
    assert!(seen_after(
        terminal::RESPONSES,
        &["event: response.completed\n"]
    ));
    assert!(seen_after(
        terminal::RESPONSES,
        &["event: response.failed\n"]
    ));
    assert!(seen_after(terminal::ANTHROPIC, &["event: message_stop\n"]));
    assert!(!seen_after(
        terminal::RESPONSES,
        &[UNSPACED_DONE, SPACED_DONE]
    ));
    assert!(!seen_after(
        terminal::ANTHROPIC,
        &[UNSPACED_DONE, SPACED_DONE]
    ));
    assert!(!seen_after(
        terminal::CHAT,
        &["event: response.completed\n", "event: message_stop\n"]
    ));
    assert!(!seen_after(terminal::RESPONSES, &["event: message_stop\n"]));
    assert!(!seen_after(
        terminal::ANTHROPIC,
        &["event: response.completed\n"]
    ));
}

#[test]
fn every_terminal_survives_every_two_chunk_split() {
    for frames in [terminal::CHAT, terminal::RESPONSES, terminal::ANTHROPIC] {
        for frame in frames {
            for split in 0..=frame.len() {
                let mut scan = TerminalScan::new(frames);
                scan.push(&frame[..split]);
                scan.push(&frame[split..]);
                assert!(
                    scan.seen,
                    "收尾帧 {frame:?} 在第 {split} 字节切分后应当仍被识别"
                );
            }
        }
    }
}

#[test]
fn terminals_arriving_one_byte_at_a_time_are_recognized_once() {
    for frames in [terminal::CHAT, terminal::RESPONSES, terminal::ANTHROPIC] {
        for frame in frames {
            let mut scan = TerminalScan::new(frames);
            let hits = frame
                .iter()
                .filter(|byte| scan.push(std::slice::from_ref(*byte)))
                .count();
            assert_eq!(hits, 1, "收尾帧 {frame:?} 只能首次命中一次");
            assert!(!scan.push(frame));
            assert!(scan.seen);
            assert!(scan.window.len() <= longest(frames).saturating_sub(1));
        }
    }
}

#[test]
fn incomplete_or_quoted_terminal_events_do_not_finish_the_stream() {
    for (frames, prefix, quoted) in [
        (
            terminal::RESPONSES,
            "event: response.completed",
            "data: {\"text\":\"event: response.completed\\n\"}\n\n",
        ),
        (
            terminal::ANTHROPIC,
            "event: message_stop",
            "data: {\"text\":\"event: message_stop\\n\"}\n\n",
        ),
    ] {
        assert!(!seen_after(frames, &[prefix]));
        assert!(!seen_after(frames, &[quoted]));
    }
}

#[test]
fn empty_terminal_table_never_retains_response_bytes() {
    let mut scan = TerminalScan::new(&[]);
    assert!(!scan.push(UNSPACED_DONE.as_bytes()));
    assert!(!scan.seen);
    assert!(scan.window.is_empty());
}

// ─── 请求体 model 的长度上限 ─────────────────────────────────

/// 一个只带临时库的服务状态：没有账号、没有自定义提供商，模型目录是空的。
///
/// 只能在 `test_support::isolated` 给出的隔离进程里建（配置快照是进程级状态）。
fn isolated_state() -> (tempfile::TempDir, ServerState) {
    crate::server::logging::process_started_at();
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let db = Db::open(&dir.path().join("agent2api.db")).expect("打开库失败");
    config::init(Some(db.clone()));
    let store = AccountStore::with_db(Some(db.clone()));
    let auth = AuthService::new(store.clone());
    let billing = BillingService::new(auth.clone());
    let state = ServerState {
        port: 0,
        panel_port: None,
        host: "127.0.0.1".parse().unwrap(),
        local_panel: false,
        config_dir: dir.path().to_path_buf(),
        ui_dir: None,
        ui_assets: None,
        login: LoginService::new(store.clone()),
        upstream: UpstreamService::new(store.clone(), auth.clone()),
        auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
        update: UpdateManager::new(dir.path().join("updates")),
        store,
        auth,
        billing,
        request_stats: Arc::new(RequestStats::with_db(Some(db.clone()), Retention::default)),
        advertisements: crate::server::core::advertisements::AdvertisementCache::new(Some(db.clone())),
        docs: crate::server::core::docs::DocsCache::new(Some(db.clone())),
        panel_events_stop: tokio_util::sync::CancellationToken::new(),
        drain_cutoff: tokio_util::sync::CancellationToken::new(),
        db: Some(db),
        upgrade_pending: Arc::new(AtomicBool::new(false)),
        startup_maintenance: Arc::new(AtomicBool::new(false)),
    };
    (dir, state)
}

#[test]
fn model_length_over_limit_is_rejected_with_400() {
    crate::test_support::isolated(
        concat!(module_path!(), "::model_length_over_limit_is_rejected_with_400"),
        || {
            let (_dir, state) = isolated_state();
            let mut payload = json!({ "model": "m".repeat(257) });
            let error = super::resolve_model(&state, &mut payload, None)
                .expect_err("超过 256 个字符的模型名应在模型解析入口被拒");
            assert_eq!(error.http_status().as_u16(), 400);
        },
    );
}

#[test]
fn model_length_at_limit_passes_through() {
    crate::test_support::isolated(
        concat!(module_path!(), "::model_length_at_limit_passes_through"),
        || {
            let (_dir, state) = isolated_state();
            let at_limit = "m".repeat(256);
            let mut payload = json!({ "model": at_limit });
            let resolved = super::resolve_model(&state, &mut payload, None)
                .expect("恰好 256 个字符的模型名不应被长度上限拒绝");
            // 隔离环境里一家可用提供商都没有：未知名字不会被目录否掉
            // （`resolve_model` 说明里的第二条例外），于是临界值应当原样通过
            assert_eq!(resolved, at_limit);
        },
    );
}

#[test]
fn model_length_rejection_does_not_echo_the_name() {
    crate::test_support::isolated(
        concat!(module_path!(), "::model_length_rejection_does_not_echo_the_name"),
        || {
            let (_dir, state) = isolated_state();
            let over_limit = "m".repeat(257);
            let mut payload = json!({ "model": over_limit });
            let error = super::resolve_model(&state, &mut payload, None)
                .expect_err("超过 256 个字符的模型名应在模型解析入口被拒");
            // 这条摘要会原样进请求日志的 error 列：不能把被拒的名字再抄一遍
            assert!(
                !error.message.contains(over_limit.as_str()),
                "拒绝文案不应回显超长的模型名"
            );
        },
    );
}
