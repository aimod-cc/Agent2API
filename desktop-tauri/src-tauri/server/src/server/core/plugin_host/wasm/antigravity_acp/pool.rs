//! `agy acp` 进程池管理、默认角色启动握手、CLI 能力探测与会话配置同步。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;

use super::super::super::process_guard::ProcessGuard;
use super::acp_proto::{self, AcpConn, AcpEvent, AcpRpcError};
use super::binary;
use super::history_gc;
use super::mcp::{McpHub, SessionMcpState, ToolCallRequest, ToolCallResponse, ENV_MCP_PORT, ENV_MCP_TOKEN};
#[cfg(windows)]
use super::mcp_shim;
use super::output_guard;
use super::profile::{self, ProxyEnv};
use super::prompt::PreparedRequest;
use super::step_usage::UsageCursor;
use super::tool_gate;

const DEFAULT_MAX_POOLED_PROCS: usize = 4;
const MAX_POOLED_PROCS_CEILING: usize = 64;
const MAX_PENDING_TOOL_PROCS_WHEN_ZERO_IDLE: usize = 4;
const DEFAULT_IDLE_TTL_SECS: u64 = 3 * 60;
const MIN_IDLE_TTL_SECS: u64 = 10;
const MAX_IDLE_TTL_SECS: u64 = 60 * 60;
const REAP_INTERVAL: Duration = Duration::from_secs(30);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

fn parse_max_pooled_procs(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .map(|v| v.min(MAX_POOLED_PROCS_CEILING))
        .unwrap_or(DEFAULT_MAX_POOLED_PROCS)
}

fn max_pooled_procs() -> usize {
    parse_max_pooled_procs(
        std::env::var("AGENT2API_AGY_MAX_POOLED_PROCS")
            .ok()
            .as_deref(),
    )
}

fn parse_idle_ttl(raw: Option<&str>) -> Duration {
    let secs = raw
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|v| v.clamp(MIN_IDLE_TTL_SECS, MAX_IDLE_TTL_SECS))
        .unwrap_or(DEFAULT_IDLE_TTL_SECS);
    Duration::from_secs(secs)
}

fn idle_ttl() -> Duration {
    parse_idle_ttl(
        std::env::var("AGENT2API_AGY_IDLE_TTL_SECS")
            .ok()
            .as_deref(),
    )
}

fn short_id(s: &str) -> String {
    s.chars().take(8).collect()
}

pub(super) fn log_proc_reuse(proc: &PooledProc, mode: &str) {
    crate::server::logging::log_with_level(
        "[AntigravityACP]",
        &format!(
            "复用 agy acp 进程（mode={}, pid={}, account={}, session={}, idle={}s）",
            mode,
            proc.pid(),
            short_id(&proc.account_id),
            short_id(&proc.session_id),
            proc.last_used.elapsed().as_secs(),
        ),
        "debug",
    );
}
const CONFIG_TIMEOUT: Duration = Duration::from_secs(30);
const TOOL_LIST_TIMEOUT: Duration = Duration::from_secs(8);
const SEED_MIN_AGY_VERSION: (u32, u32, u32) = (1, 5, 17);

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AcpCliFlags {
    pub include_default_customizations: bool,
    pub disable_telemetry: bool,
}

fn flag_cache() -> &'static Mutex<HashMap<String, AcpCliFlags>> {
    static CACHE: OnceLock<Mutex<HashMap<String, AcpCliFlags>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn probe_acp_flags(agy_path: &Path) -> AcpCliFlags {
    let key = match std::fs::metadata(agy_path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0);
            format!("{}\0{}\0{}", agy_path.display(), mtime, meta.len())
        }
        Err(_) => agy_path.display().to_string(),
    };
    if let Ok(cache) = flag_cache().lock() {
        if let Some(&flags) = cache.get(&key) {
            return flags;
        }
    }
    let mut cmd = tokio::process::Command::new(agy_path);
    cmd.arg("acp")
        .arg("--help")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let flags = match tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
        Ok(Ok(out)) => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let parsed = AcpCliFlags {
                include_default_customizations: text.contains("--include-default-customizations"),
                disable_telemetry: text.contains("--disable-telemetry")
                    || text.contains("--disable_telemetry"),
            };
            if let Ok(mut cache) = flag_cache().lock() {
                if cache.len() > 16 {
                    cache.clear();
                }
                cache.insert(key, parsed);
            }
            parsed
        }
        _ => AcpCliFlags::default(),
    };
    flags
}

pub(super) struct LiveTurnHandles {
    pub event_rx: mpsc::UnboundedReceiver<AcpEvent>,
    pub mcp_call_rx: mpsc::UnboundedReceiver<(ToolCallRequest, oneshot::Sender<ToolCallResponse>)>,
    pub prompt_rx: oneshot::Receiver<Result<Value, AcpRpcError>>,
    pub sent_prompt: Vec<Value>,
    pub pending_tools: HashMap<String, oneshot::Sender<ToolCallResponse>>,
    pub usage_cursor: UsageCursor,
}

pub(super) struct PooledProc {
    pub account_id: String,
    pub proxy: ProxyEnv,
    pub instructions_hash: String,
    pub supports_images: bool,
    pub supports_seed_replay: bool,
    pub session_id: String,
    pub current_model: String,
    pub current_effort: String,
    pub config_options: Vec<Value>,
    pub slash_commands: Vec<String>,
    pub history_hashes: Vec<String>,
    pub last_used: Instant,
    pub mcp_token: String,
    pub mcp_state: Arc<SessionMcpState>,
    pub conn: Arc<AcpConn>,
    pub workspace: PathBuf,
    _guard: ProcessGuard,
    child: tokio::process::Child,
    pub stderr_tail: Arc<Mutex<String>>,
    pub live_turn: Option<LiveTurnHandles>,
}

impl PooledProc {
    pub(super) fn pid(&self) -> u32 {
        self.child.id().unwrap_or(0)
    }

    pub(super) fn is_alive(&self) -> bool {
        !self.conn.is_closed()
    }

    fn matches_pending_tools(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        prep: &PreparedRequest,
    ) -> bool {
        if self.account_id != account_id || self.proxy != *proxy || !self.is_alive() {
            return false;
        }
        let Some(live) = &self.live_turn else {
            return false;
        };
        if live.pending_tools.is_empty() || prep.trailing_tool_results.is_empty() {
            return false;
        }
        prep.trailing_tool_results
            .iter()
            .any(|(id, _)| live.pending_tools.contains_key(id))
    }

    fn matches_idle_continuation(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        prep: &PreparedRequest,
    ) -> bool {
        if self.account_id != account_id
            || self.proxy != *proxy
            || self.instructions_hash != prep.instructions_hash
            || self.live_turn.is_some()
            || !self.is_alive()
            || self.history_hashes.is_empty()
        {
            return false;
        }
        if prep.messages.len() != self.history_hashes.len() + 1 {
            return false;
        }
        if prep.messages.last().and_then(|m| m["role"].as_str()) != Some("user") {
            return false;
        }
        prep.message_hashes[..self.history_hashes.len()] == self.history_hashes[..]
    }

    fn matches_reusable_idle(&self, account_id: &str, proxy: &ProxyEnv) -> bool {
        self.account_id == account_id
            && self.proxy == *proxy
            && self.live_turn.is_none()
            && self.is_alive()
    }

    pub(super) fn shutdown(self, hub: &McpHub) {
        self.shutdown_with_reason(hub, "shutdown");
    }

    pub(super) fn shutdown_with_reason(mut self, hub: &McpHub, reason: &str) {
        crate::server::logging::log_with_level(
            "[AntigravityACP]",
            &format!(
                "关闭 agy acp 进程（pid={}, account={}, session={}, idle={}s, reason={}）",
                self.pid(),
                short_id(&self.account_id),
                short_id(&self.session_id),
                self.last_used.elapsed().as_secs(),
                reason,
            ),
            "info",
        );
        hub.unregister(&self.mcp_token);
        self.mcp_state.bind_call_channel(None);
        self.conn.set_event_sink(None);
        self._guard.kill();
        let _ = self.child.start_kill();
        let ws = self.workspace.clone();
        crate::spawn_task(async move {
            let _ = tokio::fs::remove_dir_all(&ws).await;
        });
    }
}

fn reap_expired_in(procs: &Mutex<Vec<PooledProc>>, hub: &McpHub) {
    let ttl = idle_ttl();
    let mut removed: Vec<(PooledProc, &'static str)> = Vec::new();
    if let Ok(mut list) = procs.lock() {
        let mut i = 0;
        while i < list.len() {
            if !list[i].is_alive() {
                removed.push((list.remove(i), "exited"));
            } else if list[i].last_used.elapsed() > ttl {
                removed.push((list.remove(i), "idle_timeout"));
            } else {
                i += 1;
            }
        }
    }
    for (proc, reason) in removed {
        proc.shutdown_with_reason(hub, reason);
    }
}

pub(crate) struct AgyPool {
    hub: AsyncMutex<Option<Arc<McpHub>>>,
    procs: Arc<Mutex<Vec<PooledProc>>>,
    cancel: CancellationToken,
}

impl Default for AgyPool {
    fn default() -> Self {
        Self {
            hub: AsyncMutex::new(None),
            procs: Arc::new(Mutex::new(Vec::new())),
            cancel: CancellationToken::new(),
        }
    }
}

impl AgyPool {
    pub(super) async fn ensure_hub(&self) -> Result<Arc<McpHub>, proto::WireError> {
        let mut guard = self.hub.lock().await;
        if let Some(hub) = guard.as_ref() {
            return Ok(hub.clone());
        }
        let hub = McpHub::start(self.cancel.clone()).await?;
        *guard = Some(hub.clone());

        let procs = self.procs.clone();
        let reaper_hub = hub.clone();
        let reaper_cancel = self.cancel.clone();
        crate::spawn_task(async move {
            let interval = (idle_ttl() / 2).clamp(Duration::from_secs(5), REAP_INTERVAL);
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = reaper_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        reap_expired_in(&procs, &reaper_hub);
                    }
                }
            }
        });

        Ok(hub)
    }

    pub(super) fn len(&self) -> usize {
        self.procs.lock().map(|list| list.len()).unwrap_or(0)
    }

    pub(super) fn held_session_ids(&self) -> HashSet<String> {
        self.procs
            .lock()
            .map(|list| list.iter().map(|p| p.session_id.clone()).collect())
            .unwrap_or_default()
    }

    pub(super) fn reap_expired(&self, hub: &McpHub) {
        reap_expired_in(&self.procs, hub);
    }

    pub(super) fn take_matching_pending(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        prep: &PreparedRequest,
    ) -> Option<PooledProc> {
        let mut list = self.procs.lock().ok()?;
        let idx = list
            .iter()
            .position(|p| p.matches_pending_tools(account_id, proxy, prep))?;
        Some(list.remove(idx))
    }

    pub(super) fn take_matching_idle(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
        prep: &PreparedRequest,
    ) -> Option<PooledProc> {
        let mut list = self.procs.lock().ok()?;
        let idx = list
            .iter()
            .position(|p| p.matches_idle_continuation(account_id, proxy, prep))?;
        Some(list.remove(idx))
    }

    /// 优先取同账号同代理下最久未使用的空闲进程，供 `session/new` 复用，避免每条独立请求都新起进程。
    pub(super) fn take_reusable_idle(
        &self,
        account_id: &str,
        proxy: &ProxyEnv,
    ) -> Option<PooledProc> {
        let mut list = self.procs.lock().ok()?;
        let idx = list
            .iter()
            .enumerate()
            .filter(|(_, p)| p.matches_reusable_idle(account_id, proxy))
            .min_by_key(|(_, p)| p.last_used)
            .map(|(idx, _)| idx)?;
        Some(list.remove(idx))
    }

    /// 启动新进程前若池中已达上限，提前淘汰最老的空闲进程，避免峰值进程数超出上限。
    pub(super) fn evict_before_spawn(&self, hub: &McpHub) {
        let max_procs = max_pooled_procs();
        let mut evicted = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            if max_procs == 0 {
                let mut i = 0;
                while i < list.len() {
                    if list[i].live_turn.is_none() {
                        evicted.push(list.remove(i));
                    } else {
                        i += 1;
                    }
                }
            } else {
                while list.len() >= max_procs {
                    let victim = list
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.live_turn.is_none())
                        .min_by_key(|(_, p)| p.last_used)
                        .map(|(idx, _)| idx);
                    match victim {
                        Some(idx) => evicted.push(list.remove(idx)),
                        None => break,
                    }
                }
            }
        }
        for old in evicted {
            old.shutdown_with_reason(hub, "evict_before_spawn");
        }
    }

    pub(super) fn put_back(&self, mut proc: PooledProc, hub: &McpHub) {
        if self.cancel.is_cancelled() {
            proc.shutdown_with_reason(hub, "pool_cancelled");
            return;
        }
        if !proc.is_alive() {
            proc.shutdown_with_reason(hub, "exited");
            return;
        }
        let max_procs = max_pooled_procs();
        if max_procs == 0 && proc.live_turn.is_none() {
            proc.shutdown_with_reason(hub, "pool_disabled");
            return;
        }
        let cap = if max_procs == 0 {
            MAX_PENDING_TOOL_PROCS_WHEN_ZERO_IDLE
        } else {
            max_procs
        };
        proc.last_used = Instant::now();
        let mut evicted = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            while list.len() >= cap {
                let victim = list
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.live_turn.is_none())
                    .min_by_key(|(_, p)| p.last_used)
                    .map(|(idx, _)| idx)
                    .or_else(|| {
                        list.iter()
                            .enumerate()
                            .min_by_key(|(_, p)| p.last_used)
                            .map(|(idx, _)| idx)
                    });
                match victim {
                    Some(idx) => evicted.push(list.remove(idx)),
                    None => break,
                }
            }
            list.push(proc);
        } else {
            proc.shutdown_with_reason(hub, "pool_lock_error");
        }
        for old in evicted {
            old.shutdown_with_reason(hub, "pool_evicted");
        }
    }

    pub(crate) fn evict_account(&self, account_id: &str) {
        let mut removed = Vec::new();
        if let Ok(mut list) = self.procs.lock() {
            let mut i = 0;
            while i < list.len() {
                if list[i].account_id == account_id {
                    removed.push(list.remove(i));
                } else {
                    i += 1;
                }
            }
        }
        if let Ok(guard) = self.hub.try_lock() {
            if let Some(hub) = guard.as_ref() {
                for proc in removed {
                    proc.shutdown_with_reason(hub, "account_evicted");
                }
                return;
            }
        }
        for mut proc in removed {
            proc._guard.kill();
            let _ = proc.child.start_kill();
            let _ = std::fs::remove_dir_all(&proc.workspace);
        }
    }

    pub(crate) fn shutdown(&self) {
        self.cancel.cancel();
        let drained: Vec<PooledProc> = self
            .procs
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        if let Ok(mut guard) = self.hub.try_lock() {
            if let Some(hub) = guard.take() {
                for proc in drained {
                    proc.shutdown_with_reason(&hub, "pool_shutdown");
                }
                hub.shutdown();
                return;
            }
        }
        for mut proc in drained {
            proc._guard.kill();
            let _ = proc.child.start_kill();
            let _ = std::fs::remove_dir_all(&proc.workspace);
        }
    }
}

pub(super) async fn reset_proc_for_new_session(
    proc: &mut PooledProc,
    gemini_dir: &Path,
    prep: &PreparedRequest,
    pool: &AgyPool,
    cancel: &CancellationToken,
) -> Result<(), proto::WireError> {
    let log_file = output_guard::log_file_path(&proc.workspace);
    let req = proc.conn.request(
        "session/new",
        json!({
            "cwd": proc.workspace.to_string_lossy(),
            "mcpServers": [],
        }),
        Some(STARTUP_TIMEOUT),
    );
    let session = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Err(proto::WireError::with_code("Antigravity 会话初始化已取消", "aborted"));
        }
        res = req => res.map_err(|e| {
            let log_tail = acp_proto::read_log_tail(&log_file, 64 * 1024);
            acp_proto::classify_agy_error_with_log(&e.message, log_tail.as_deref())
        })?,
    };
    let session_id = session["sessionId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            proto::WireError::with_code("agy session/new 未返回会话编号", "antigravity_upstream")
        })?
        .to_string();
    let current_model = session
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let config_options = session["configOptions"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    proc.instructions_hash = prep.instructions_hash.clone();
    proc.session_id = session_id;
    proc.current_model = current_model;
    proc.current_effort.clear();
    proc.config_options = config_options;
    proc.slash_commands.clear();
    proc.history_hashes.clear();
    proc.live_turn = None;
    if let Ok(mut tail) = proc.stderr_tail.lock() {
        tail.clear();
    }

    history_gc::record_session(gemini_dir, &proc.session_id);
    let mut held = pool.held_session_ids();
    held.insert(proc.session_id.clone());
    history_gc::maybe_prune_in_background(held);
    Ok(())
}

pub(super) async fn spawn_acp_proc(
    agy_path: &Path,
    account_id: &str,
    gemini_dir: &Path,
    proxy: &ProxyEnv,
    prep: &PreparedRequest,
    mcp_tools: Vec<Value>,
    hub: &Arc<McpHub>,
    pool: &AgyPool,
    cancel: &CancellationToken,
) -> Result<PooledProc, proto::WireError> {
    pool.evict_before_spawn(hub);

    let ws_root = profile::runtime_root().join("workspaces");
    profile::ensure_private_dir(&ws_root)?;
    let workspace = ws_root.join(format!("ws-{}", binary::random_hex(12)));
    // 统一采用官方默认角色 + 技能排除 + 纯 Rust PreToolUse 钩子，避免自定义 `--agent` 触发 4 倍扣费。
    let hook_env = tool_gate::write_default_agent_workspace(
        &workspace,
        gemini_dir,
        &["mcp_ide-tools_*"],
    )?;

    let cli_flags = probe_acp_flags(agy_path).await;
    let mcp_token = binary::random_hex(24);
    let mcp_state = SessionMcpState::new(mcp_tools);
    hub.register(mcp_token.clone(), mcp_state.clone());

    let log_file = output_guard::log_file_path(&workspace);
    let mut cmd = tokio::process::Command::new(agy_path);
    cmd.current_dir(&workspace)
        .arg("acp")
        .arg("--log-file")
        .arg(&log_file)
        .arg("--ide-mcp-port")
        .arg(hub.port().to_string())
        .arg(format!("--gemini_dir={}", gemini_dir.display()));
    if cli_flags.include_default_customizations {
        cmd.arg("--include-default-customizations=false");
    }
    if cli_flags.disable_telemetry {
        cmd.arg("--disable-telemetry");
    }
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    profile::apply_child_env(&mut cmd, proxy);
    // 清理外部 JetSki/Antigravity 环境继承的 PATH 还原变量，避免 agy 启动子进程时冲掉私有垫片目录。
    cmd.env_remove("JETSKI_MCP_ENV_RESTORE_PREFIX")
        .env_remove("JETSKI_MCP_ENV_RESTORE_VARS");
    let path_sep = if cfg!(windows) { ";" } else { ":" };
    let old_path = std::env::var("PATH").unwrap_or_default();
    cmd.env("PATH", format!("{}{path_sep}{old_path}", hub.shim_dir().display()))
        .env(ENV_MCP_PORT, hub.port().to_string())
        .env(ENV_MCP_TOKEN, &mcp_token);
    for (k, v) in hook_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
        cmd.env(mcp_shim::ENV_MCP_BIN, hub.exe_path());
        let pathext = mcp_shim::ensure_windows_pathext(std::env::var("PATHEXT").ok().as_deref());
        cmd.env("PATHEXT", pathext);
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            hub.unregister(&mcp_token);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(proto::WireError::with_code(
                "启动官方 Antigravity CLI (agy acp) 失败",
                "antigravity_cli_missing",
            ));
        }
    };
    let guard = match ProcessGuard::new(&child) {
        Ok(g) => g,
        Err(reason) => {
            let _ = child.start_kill();
            hub.unregister(&mcp_token);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(proto::WireError::with_code(reason, "internal"));
        }
    };
    let stdin = child.stdin.take().ok_or_else(|| {
        guard.kill();
        hub.unregister(&mcp_token);
        proto::WireError::with_code("无法打开 agy 标准输入管道", "internal")
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        guard.kill();
        hub.unregister(&mcp_token);
        proto::WireError::with_code("无法打开 agy 标准输出管道", "internal")
    })?;
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        crate::spawn_task(async move {
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        if let Ok(mut g) = tail.lock() {
                            g.push_str(&text);
                            if g.len() > 16 * 1024 {
                                let keep = g.len() - 16 * 1024;
                                g.drain(..keep);
                            }
                        }
                    }
                }
            }
        });
    }

    let conn = AcpConn::spawn(stdin, stdout, mcp_state.clone());

    let handshake = async {
        let init = conn
            .request(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": { "name": "agent2api", "version": env!("CARGO_PKG_VERSION") },
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    }
                }),
                Some(STARTUP_TIMEOUT),
            )
            .await
            .map_err(|e| {
                let log_tail = acp_proto::read_log_tail(&log_file, 64 * 1024);
                acp_proto::classify_agy_error_with_log(&e.message, log_tail.as_deref())
            })?;

        let caps = &init["agentCapabilities"];
        let supports_images = caps
            .pointer("/promptCapabilities/image")
            .and_then(Value::as_bool)
            .or_else(|| {
                caps.pointer("/prompt_capabilities/image")
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let agent_ver = init
            .pointer("/agentInfo/version")
            .and_then(Value::as_str)
            .and_then(binary::parse_version);
        let supports_seed_replay = agent_ver.is_some_and(|v| v >= SEED_MIN_AGY_VERSION);

        // 不再使用 `_meta.antigravity.systemPrompt.append` 附加客户端系统提示词：
        // 上游对附在系统指令中的第三方 Agent 提示词会直接返回假 429，改由首轮 `<external_system_instructions>` 携带。
        let session = conn
            .request(
                "session/new",
                json!({
                    "cwd": workspace.to_string_lossy(),
                    "mcpServers": [],
                }),
                Some(STARTUP_TIMEOUT),
            )
            .await
            .map_err(|e| {
                let log_tail = acp_proto::read_log_tail(&log_file, 64 * 1024);
                acp_proto::classify_agy_error_with_log(&e.message, log_tail.as_deref())
            })?;
        let session_id = session["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                proto::WireError::with_code("agy session/new 未返回会话编号", "antigravity_upstream")
            })?
            .to_string();
        let current_model = session
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let config_options = session["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok::<_, proto::WireError>((
            session_id,
            current_model,
            config_options,
            supports_images,
            supports_seed_replay,
        ))
    };

    let (session_id, current_model, config_options, supports_images, supports_seed_replay) =
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                guard.kill();
                let _ = child.start_kill();
                hub.unregister(&mcp_token);
                let _ = std::fs::remove_dir_all(&workspace);
                return Err(proto::WireError::with_code("Antigravity 会话初始化已取消", "aborted"));
            }
            res = handshake => match res {
                Ok(v) => v,
                Err(err) => {
                    guard.kill();
                    let _ = child.start_kill();
                    hub.unregister(&mcp_token);
                    let _ = std::fs::remove_dir_all(&workspace);
                    return Err(err);
                }
            }
        };

    // 登记网关自建会话并触发后台过期历史清理（48 小时 TTL），防止磁盘无限增长。
    history_gc::record_session(gemini_dir, &session_id);
    let mut held = pool.held_session_ids();
    held.insert(session_id.clone());
    history_gc::maybe_prune_in_background(held);

    crate::server::logging::log_with_level(
        "[AntigravityACP]",
        &format!(
            "启动 agy acp 进程（pid={}, account={}, session={}, pooled={}）",
            child.id().unwrap_or(0),
            short_id(account_id),
            short_id(&session_id),
            pool.len(),
        ),
        "info",
    );

    Ok(PooledProc {
        account_id: account_id.to_string(),
        proxy: proxy.clone(),
        instructions_hash: prep.instructions_hash.clone(),
        supports_images,
        supports_seed_replay,
        session_id,
        current_model,
        current_effort: String::new(),
        config_options,
        slash_commands: Vec::new(),
        history_hashes: Vec::new(),
        last_used: Instant::now(),
        mcp_token,
        mcp_state,
        conn,
        workspace,
        _guard: guard,
        child,
        stderr_tail,
        live_turn: None,
    })
}

pub(super) async fn configure_proc_for_turn(
    proc: &mut PooledProc,
    requested_model: &str,
    requested_effort: Option<&str>,
    mcp_tools: Vec<Value>,
    hub: &McpHub,
) -> Result<(), proto::WireError> {
    let (model_pick, thought_pick) = acp_proto::resolve_config_selection(
        &proc.config_options,
        requested_model,
        requested_effort,
    );
    let mut model_applied = false;
    if let Some((config_id, value)) = model_pick {
        let already = proc.config_options.iter().any(|opt| {
            opt["id"].as_str() == Some(config_id.as_str())
                && opt["currentValue"].as_str() == Some(value.as_str())
        });
        if !already {
            let reply = proc
                .conn
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": proc.session_id, "configId": config_id, "value": value }),
                    Some(CONFIG_TIMEOUT),
                )
                .await;
            match reply {
                Ok(res) => {
                    if let Some(opts) = res["configOptions"].as_array() {
                        proc.config_options = opts.clone();
                    }
                    proc.current_model = value;
                    model_applied = true;
                }
                Err(err) if err.code == -32601 => {}
                Err(err) => return Err(acp_proto::classify_agy_error(&err.message)),
            }
        } else {
            proc.current_model = value;
            model_applied = true;
        }
    }

    let (_, refreshed_thought) = acp_proto::resolve_config_selection(
        &proc.config_options,
        requested_model,
        requested_effort,
    );
    if let Some((config_id, value)) = refreshed_thought.or(thought_pick) {
        let already = proc.config_options.iter().any(|opt| {
            opt["id"].as_str() == Some(config_id.as_str())
                && opt["currentValue"].as_str() == Some(value.as_str())
        });
        if !already {
            if let Ok(res) = proc
                .conn
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": proc.session_id, "configId": config_id, "value": value }),
                    Some(CONFIG_TIMEOUT),
                )
                .await
            {
                if let Some(opts) = res["configOptions"].as_array() {
                    proc.config_options = opts.clone();
                }
                proc.current_effort = value;
            }
        } else {
            proc.current_effort = value;
        }
    }

    if !model_applied && !proc.current_model.eq_ignore_ascii_case(requested_model) {
        proc.conn
            .request(
                "session/set_model",
                json!({ "sessionId": proc.session_id, "modelId": requested_model }),
                Some(CONFIG_TIMEOUT),
            )
            .await
            .map_err(|err| acp_proto::classify_agy_error(&err.message))?;
        proc.current_model = requested_model.to_string();
    }

    let has_tools = !mcp_tools.is_empty();
    let (target_ver, needs_wait) = proc.mcp_state.set_tools(mcp_tools);
    if has_tools && needs_wait {
        proc.mcp_state.wait_listed(target_ver, TOOL_LIST_TIMEOUT, hub).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_max_pooled_procs_with_bounds() {
        assert_eq!(parse_max_pooled_procs(None), DEFAULT_MAX_POOLED_PROCS);
        assert_eq!(parse_max_pooled_procs(Some("")), DEFAULT_MAX_POOLED_PROCS);
        assert_eq!(parse_max_pooled_procs(Some("abc")), DEFAULT_MAX_POOLED_PROCS);
        assert_eq!(parse_max_pooled_procs(Some("0")), 0);
        assert_eq!(parse_max_pooled_procs(Some(" 6 ")), 6);
        assert_eq!(parse_max_pooled_procs(Some("999")), MAX_POOLED_PROCS_CEILING);
    }

    #[test]
    fn parses_idle_ttl_with_bounds() {
        assert_eq!(parse_idle_ttl(None), Duration::from_secs(DEFAULT_IDLE_TTL_SECS));
        assert_eq!(parse_idle_ttl(Some("bad")), Duration::from_secs(DEFAULT_IDLE_TTL_SECS));
        assert_eq!(parse_idle_ttl(Some("1")), Duration::from_secs(MIN_IDLE_TTL_SECS));
        assert_eq!(parse_idle_ttl(Some("90")), Duration::from_secs(90));
        assert_eq!(parse_idle_ttl(Some("99999")), Duration::from_secs(MAX_IDLE_TTL_SECS));
    }
}
