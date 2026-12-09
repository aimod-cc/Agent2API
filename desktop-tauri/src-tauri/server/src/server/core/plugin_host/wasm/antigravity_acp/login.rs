//! 官方 `agy acp --login` 交互式 Google OAuth 登录流程。
//! PKCE、换取令牌与全部 7 项最新权限（含 `aicode`）均由官方 `agy` 二进制完成；
//! 凭证回读进入主程序加密账号库后，临时隔离目录立即销毁。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::super::context::{Context, Shared};
use super::super::super::process_guard::ProcessGuard;
use super::{acp_proto, binary, cli, profile};

const OFFICIAL_REDIRECT: &str = "https://antigravity.google/oauth-callback";
const LOGIN_TTL: Duration = Duration::from_secs(10 * 60);
const URL_WAIT_TIMEOUT: Duration = Duration::from_secs(40);
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(90);

struct LoginSession {
    shared: std::sync::Weak<Shared>,
    agy_path: PathBuf,
    proxy: profile::ProxyEnv,
    state: String,
    staging: PathBuf,
    profile_dir: PathBuf,
    blocker_dir: PathBuf,
    cancel: CancellationToken,
    until: tokio::time::Instant,
    child: AsyncMutex<Option<LiveLoginChild>>,
}

struct LiveLoginChild {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    guard: Option<ProcessGuard>,
    output_tail: Arc<Mutex<String>>,
}

impl LoginSession {
    async fn cleanup(&self) {
        self.cancel.cancel();
        if let Some(mut live) = self.child.lock().await.take() {
            if let Some(g) = &live.guard {
                g.kill();
            }
            let _ = live.child.start_kill();
        }
        let staging = self.staging.clone();
        let _ = tokio::fs::remove_dir_all(&staging).await;
    }

    fn force_kill_sync(&self) {
        self.cancel.cancel();
        if let Ok(mut guard) = self.child.try_lock() {
            if let Some(mut live) = guard.take() {
                if let Some(g) = &live.guard {
                    g.kill();
                }
                let _ = live.child.start_kill();
            }
        }
        let _ = std::fs::remove_dir_all(&self.staging);
    }
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<LoginSession>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<LoginSession>>>> = OnceLock::new();
    MAP.get_or_init(Mutex::default)
}

pub(crate) fn close_for_shared(shared: &Arc<Shared>) {
    let victims: Vec<Arc<LoginSession>> = sessions()
        .lock()
        .map(|mut map| {
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, s)| {
                    s.shared
                        .upgrade()
                        .is_none_or(|owner| Arc::ptr_eq(&owner, shared))
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        })
        .unwrap_or_default();
    for session in victims {
        session.force_kill_sync();
    }
}

pub(crate) fn cancel_sync(flow: &str) {
    if flow.is_empty() {
        return;
    }
    let removed = sessions().lock().ok().and_then(|mut map| map.remove(flow));
    if let Some(session) = removed {
        session.force_kill_sync();
    }
}

pub(super) async fn start(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let flow = params["flow"]
        .as_str()
        .filter(|f| f.starts_with("login_") && f.len() <= 128 && !f.chars().any(char::is_control))
        .ok_or_else(|| proto::WireError::with_code("缺少有效的受控登录流程标识", "bad_params"))?
        .to_string();
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let proxy = profile::resolve_proxy_env(context)?;

    let root = profile::runtime_root().join("login-staging");
    profile::ensure_private_dir(&root)?;
    let staging = root.join(format!("login-{}", binary::random_hex(12)));
    let profile_dir = staging.join("profile");
    profile::ensure_private_dir(&profile_dir)?;
    let blocker_dir = cli::create_browser_blocker_dir(&staging)?;

    let mut cmd = tokio::process::Command::new(&agy.path);
    cmd.current_dir(&staging)
        .arg("acp")
        .arg("--login")
        .arg(format!("--gemini_dir={}", profile_dir.display()))
        .kill_on_drop(true)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    profile::apply_child_env(&mut cmd, &proxy);

    let sep = if cfg!(windows) { ";" } else { ":" };
    let old_path = std::env::var("PATH").unwrap_or_default();
    let browser_shim = blocker_dir.join(if cfg!(windows) { "open.cmd" } else { "open" });
    cmd.env("PATH", format!("{}{sep}{old_path}", blocker_dir.display()))
        .env("BROWSER", &browser_shim);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        if !pathext.split(';').any(|ext| ext.eq_ignore_ascii_case(".CMD")) {
            cmd.env("PATHEXT", format!("{pathext};.CMD"));
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(proto::WireError::with_code(
                "启动官方 agy 登录进程失败，请确认已安装支持 acp --login 的官方 Antigravity CLI",
                "antigravity_cli_missing",
            ));
        }
    };
    let guard = ProcessGuard::new(&child).ok();
    let stdin = child.stdin.take().ok_or_else(|| {
        if let Some(g) = &guard { g.kill(); }
        let _ = std::fs::remove_dir_all(&staging);
        proto::WireError::with_code("无法打开 agy 登录输入通道", "internal")
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (url_tx, mut url_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let output_tail = Arc::new(Mutex::new(String::new()));
    for pipe_opt in [
        stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
    ] {
        let Some(mut pipe) = pipe_opt else { continue };
        let tx = url_tx.clone();
        let tail = output_tail.clone();
        crate::spawn_task(async move {
            let mut buf = [0u8; 4096];
            let mut acc = String::new();
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        if let Ok(mut g) = tail.lock() {
                            g.push_str(&chunk);
                            if g.len() > 8192 {
                                let mut drop_n = g.len() - 8192;
                                while drop_n < g.len() && !g.is_char_boundary(drop_n) {
                                    drop_n += 1;
                                }
                                g.drain(..drop_n);
                            }
                        }
                        if acc.len() < 32 * 1024 {
                            acc.push_str(&chunk);
                            if let Some(found) = extract_auth_url(&acc) {
                                let _ = tx.send(found);
                            }
                        }
                    }
                }
            }
        });
    }
    drop(url_tx);

    let cancel = context.shared.cancel.child_token();
    let auth_url = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            if let Some(g) = &guard { g.kill(); }
            let _ = child.start_kill();
            let _ = std::fs::remove_dir_all(&staging);
            return Err(proto::WireError::with_code("Antigravity 登录已取消", "aborted"));
        }
        res = tokio::time::timeout(URL_WAIT_TIMEOUT, url_rx.recv()) => match res {
            Ok(Some(url)) => url,
            _ => {
                if let Some(g) = &guard { g.kill(); }
                let _ = child.start_kill();
                let _ = std::fs::remove_dir_all(&staging);
                return Err(proto::WireError::with_code(
                    "官方 agy 未在规定时间内返回 Google 授权链接，请升级官方 Antigravity CLI 后重试",
                    "antigravity_oauth_failed",
                ));
            }
        }
    };

    let state = validate_auth_url(&auth_url).map_err(|reason| {
        if let Some(g) = &guard { g.kill(); }
        let _ = child.start_kill();
        let _ = std::fs::remove_dir_all(&staging);
        proto::WireError::with_code(reason, "antigravity_oauth_failed")
    })?;

    let until = tokio::time::Instant::now() + LOGIN_TTL;
    let session = Arc::new(LoginSession {
        shared: Arc::downgrade(&context.shared),
        agy_path: agy.path,
        proxy,
        state: state.clone(),
        staging,
        profile_dir,
        blocker_dir,
        cancel: cancel.clone(),
        until,
        child: AsyncMutex::new(Some(LiveLoginChild {
            child,
            stdin,
            guard,
            output_tail,
        })),
    });

    if let Ok(mut map) = sessions().lock() {
        let now = tokio::time::Instant::now();
        let expired: Vec<String> = map
            .iter()
            .filter(|(_, s)| s.until <= now || s.cancel.is_cancelled())
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            if let Some(old) = map.remove(&key) {
                old.force_kill_sync();
            }
        }
        if let Some(prev) = map.insert(flow.clone(), session.clone()) {
            prev.force_kill_sync();
        }
    }

    // 超时自动回收临时登录进程与目录
    let reaper_flow = flow.clone();
    let reaper_session = session.clone();
    crate::spawn_task(async move {
        tokio::select! {
            _ = tokio::time::sleep_until(reaper_session.until) => {},
            _ = reaper_session.cancel.cancelled() => {},
        }
        let removed = sessions()
            .lock()
            .ok()
            .and_then(|mut map| {
                if map.get(&reaper_flow).is_some_and(|s| Arc::ptr_eq(s, &reaper_session)) {
                    map.remove(&reaper_flow)
                } else {
                    None
                }
            });
        if let Some(s) = removed {
            s.cleanup().await;
        }
    });

    Ok(json!({ "url": auth_url, "state": state }))
}

pub(super) async fn callback(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let flow = params["flow"]
        .as_str()
        .filter(|f| f.starts_with("login_") && f.len() <= 128)
        .ok_or_else(|| proto::WireError::with_code("登录流程标识无效", "bad_params"))?;
    let raw_input = params["input"]
        .as_str()
        .or_else(|| params["url"].as_str())
        .or_else(|| params["code"].as_str())
        .unwrap_or("")
        .trim();

    let session = sessions()
        .lock()
        .ok()
        .and_then(|map| map.get(flow).cloned())
        .ok_or_else(|| {
            proto::WireError::with_code("Antigravity 登录会话已过期或不存在，请重新发起登录", "antigravity_oauth_failed")
        })?;
    if session
        .shared
        .upgrade()
        .is_none_or(|owner| !Arc::ptr_eq(&owner, &context.shared))
    {
        return Err(proto::WireError::with_code("登录会话不属于当前插件", "forbidden"));
    }

    let code = match extract_auth_code(raw_input, &session.state) {
        Ok(code) => code,
        Err(hint) => {
            return Ok(json!({ "retryable": true, "hint": hint }));
        }
    };

    // 从映射移除，确保一次授权码只提交一次，且无论成败都清理临时目录
    if let Ok(mut map) = sessions().lock() {
        map.remove(flow);
    }

    let outcome = async {
        let LiveLoginChild {
            mut child,
            mut stdin,
            guard,
            output_tail,
        } = session.child.lock().await.take().ok_or_else(|| {
            proto::WireError::with_code("该次 Antigravity 登录已提交或已结束，请重新发起", "antigravity_oauth_failed")
        })?;
        let line = format!("{code}\n");
        stdin.write_all(line.as_bytes()).await.map_err(|_| {
            proto::WireError::with_code("官方 agy 登录进程已退出，请重新发起登录", "antigravity_oauth_failed")
        })?;
        let _ = stdin.flush().await;
        // Tokio 的 ChildStdin::shutdown 是空操作，必须显式 drop 关闭管道以向 agy 发送 EOF。
        drop(stdin);

        let status = tokio::select! {
            biased;
            _ = context.shared.cancel.cancelled() => {
                if let Some(g) = &guard { g.kill(); }
                return Err(proto::WireError::with_code("Antigravity 登录已取消", "aborted"));
            }
            res = tokio::time::timeout(EXCHANGE_TIMEOUT, child.wait()) => match res {
                Ok(Ok(s)) => s,
                Ok(Err(_)) => return Err(proto::WireError::with_code("官方 agy 换取凭据异常中断", "antigravity_oauth_failed")),
                Err(_) => {
                    if let Some(g) = &guard { g.kill(); }
                    return Err(proto::WireError::with_code("官方 agy 换取凭据超时，请检查代理或网络后重试", "timeout"));
                }
            }
        };
        if let Some(g) = &guard {
            g.kill();
        }
        if !status.success() {
            let tail = output_tail.lock().map(|s| s.clone()).unwrap_or_default();
            let lower = tail.to_ascii_lowercase();
            return Err(if lower.contains("invalid_grant") {
                proto::WireError::with_code("Google 授权码已失效或已使用，请重新发起登录", "antigravity_oauth_failed")
            } else if lower.contains("proxy")
                || lower.contains("connection refused")
                || lower.contains("timed out")
                || lower.contains("timeout")
                || lower.contains("no such host")
                || lower.contains("network is unreachable")
                || lower.contains("dial tcp")
                || lower.contains("eof")
            {
                proto::WireError::with_code("官方 agy 换取凭据时无法连接 Google，请检查「网络」代理设置后重试", "antigravity_oauth_failed")
            } else {
                proto::WireError::with_code("官方 agy 未能完成 Google 登录，请重新发起并使用新的授权码", "antigravity_oauth_failed")
            });
        }

        // 用官方 `agy models` 再确认一次新账号可用并拿到完整刷新后令牌
        let probe_args = vec![
            format!("--gemini_dir={}", session.profile_dir.display()),
            "models".into(),
        ];
        let probe = cli::run_agy_oneshot(
            &session.agy_path,
            &probe_args,
            &session.staging,
            &session.proxy,
            &session.blocker_dir,
            Duration::from_secs(20),
            &context.shared.cancel,
        )
        .await?;
        if probe.code != 0 {
            return Err(acp_proto::classify_agy_error(&format!(
                "{}\n{}",
                probe.stderr, probe.stdout
            )));
        }

        let snap = profile::read_token_file(&session.profile_dir)?
            .filter(|s| s.has_refresh())
            .ok_or_else(|| {
                proto::WireError::with_code(
                    "官方 agy 登录完成但未保存长期续期凭据（refresh_token），请重试",
                    "antigravity_oauth_failed",
                )
            })?;
        Ok::<_, proto::WireError>(json!({ "token": snap.to_patch() }))
    }
    .await;

    session.cleanup().await;
    outcome
}

pub(super) async fn cancel(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let flow = params["flow"].as_str().unwrap_or("");
    let removed = sessions().lock().ok().and_then(|mut map| {
        if map
            .get(flow)
            .and_then(|s| s.shared.upgrade())
            .is_some_and(|owner| Arc::ptr_eq(&owner, &context.shared))
        {
            map.remove(flow)
        } else {
            None
        }
    });
    if let Some(session) = removed {
        session.cleanup().await;
    }
    Ok(Value::Null)
}

fn strip_ansi(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            while let Some(next) = chars.next() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn extract_auth_url(raw: &str) -> Option<String> {
    let clean = strip_ansi(raw);
    let start = clean.find("https://accounts.google.com/")?;
    let rest = &clean[start..];
    // 必须读到 URL 后的分隔空白/引号/换行，确保不是半截分片
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))?;
    let candidate = &rest[..end];
    (candidate.len() <= 16 * 1024).then(|| candidate.to_string())
}

fn validate_auth_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw).map_err(|_| "官方 agy 返回的授权地址格式无效".to_string())?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("accounts.google.com")
        || !matches!(parsed.path(), "/o/oauth2/auth" | "/o/oauth2/v2/auth")
    {
        return Err("官方 agy 返回了非预期的 Google 授权地址".into());
    }
    let mut response_type = None;
    let mut state = None;
    let mut challenge = None;
    let mut method = None;
    let mut redirect = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "response_type" => response_type = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "code_challenge" => challenge = Some(v.into_owned()),
            "code_challenge_method" => method = Some(v.into_owned()),
            "redirect_uri" => redirect = Some(v.into_owned()),
            _ => {}
        }
    }
    if response_type.as_deref() != Some("code")
        || method.as_deref() != Some("S256")
        || challenge.as_deref().is_none_or(str::is_empty)
        || redirect.as_deref() != Some(OFFICIAL_REDIRECT)
    {
        return Err("官方 agy 授权链接参数不符合预期，请更新官方 CLI 后重试".into());
    }
    state
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(|| "官方 agy 授权链接缺少 state 校验字段".into())
}

fn extract_auth_code(raw: &str, expected_state: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 16 * 1024 || trimmed.chars().any(char::is_control) {
        return Err("请粘贴 Google 登录完成后页面显示的授权码，或完整回调地址".into());
    }
    if !trimmed.contains("://") {
        let valid = trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'-'));
        if !valid {
            return Err("授权码格式不正确，请重新复制完整的回调地址或授权码".into());
        }
        return Ok(trimmed.to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "粘贴的回调地址格式无效".to_string())?;
    let expected = url::Url::parse(OFFICIAL_REDIRECT).expect("static valid url");
    if parsed.origin() != expected.origin() || parsed.path() != expected.path() {
        return Err("请粘贴最终停留在 antigravity.google/oauth-callback 的完整页面地址".into());
    }
    let mut codes = Vec::new();
    let mut states = Vec::new();
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "error" => return Err("Google 页面显示授权被取消或拒绝，请重新发起登录".into()),
            "code" => codes.push(v.into_owned()),
            "state" => states.push(v.into_owned()),
            _ => {}
        }
    }
    if states.len() != 1 || states[0] != expected_state {
        return Err("该回调地址不属于本次登录会话，请核对后重新粘贴或重新发起登录".into());
    }
    if codes.len() != 1 || codes[0].is_empty() {
        return Err("回调地址中缺少有效的授权码（code），请确认复制了完整地址".into());
    }
    Ok(codes.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_official_url_and_callback() {
        let url = "https://accounts.google.com/o/oauth2/auth?client_id=abc&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&state=st123&code_challenge=ch123&code_challenge_method=S256";
        let state = validate_auth_url(url).expect("valid url");
        assert_eq!(state, "st123");
        let cb = "https://antigravity.google/oauth-callback?state=st123&code=4/0Axyz_123";
        assert_eq!(extract_auth_code(cb, "st123").expect("code"), "4/0Axyz_123");
        assert!(extract_auth_code(cb, "wrong").is_err());
        assert_eq!(extract_auth_code("4/0ArawCode", "st123").expect("raw"), "4/0ArawCode");
    }
}
