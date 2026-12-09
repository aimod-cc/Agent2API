//! 官方 `agy` 一次性命令执行器：查模型（`agy models`）、查额度（`agy usage --json`）、
//! 官方续期（由 `agy` 自身换发新令牌并回读）、以及导入旧凭证校验。
//! 后台命令均阻断浏览器唤起（防弹出登录页），并受 `ProcessGuard` 进程树保护。

use std::path::{Path, PathBuf};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::super::context::Context;
use super::super::super::process_guard::ProcessGuard;
use super::{acp_proto, binary, mcp, profile};

const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const MODELS_TIMEOUT: Duration = Duration::from_secs(25);
const USAGE_TIMEOUT: Duration = Duration::from_secs(25);
const TIER_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const CREDITS_TIMEOUT: Duration = Duration::from_secs(15);

const ONESHOT_LOG_TAIL_BYTES: usize = 64 * 1024;

pub(super) struct CliOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub log_tail: Option<String>,
}

pub(super) fn create_browser_blocker_dir(parent: &Path) -> Result<PathBuf, proto::WireError> {
    let dir = parent.join("launchers");
    profile::ensure_private_dir(&dir)?;
    #[cfg(windows)]
    {
        for name in ["open.cmd", "xdg-open.cmd", "rundll32.cmd"] {
            std::fs::write(dir.join(name), "@echo off\r\nexit /b 1\r\n").map_err(|_| {
                proto::WireError::with_code("无法创建浏览器拦截垫片", "internal")
            })?;
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["open", "xdg-open"] {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 1\n").map_err(|_| {
                proto::WireError::with_code("无法创建浏览器拦截垫片", "internal")
            })?;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
        }
    }
    Ok(dir)
}

async fn run_agy_oneshot_raw(
    agy_path: &Path,
    args: &[String],
    cwd: &Path,
    proxy: &profile::ProxyEnv,
    blocker_dir: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(i32, String, String), proto::WireError> {
    let mut cmd = tokio::process::Command::new(agy_path);
    cmd.current_dir(cwd)
        .args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    profile::apply_child_env(&mut cmd, proxy);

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

    let child = cmd.spawn().map_err(|_| {
        proto::WireError::with_code("无法启动官方 Antigravity CLI (agy)", "antigravity_cli_missing")
    })?;
    let guard = ProcessGuard::new(&child).ok();

    let output = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            if let Some(g) = &guard { g.kill(); }
            return Err(proto::WireError::with_code("Antigravity CLI 操作已取消", "aborted"));
        }
        res = tokio::time::timeout(timeout, child.wait_with_output()) => match res {
            Ok(Ok(out)) => out,
            Ok(Err(_)) => return Err(proto::WireError::with_code("执行官方 Antigravity CLI 失败", "antigravity_transient")),
            Err(_) => {
                if let Some(g) = &guard { g.kill(); }
                return Err(acp_proto::classify_agy_error("timeout waiting for agy command"));
            }
        }
    };
    if let Some(g) = &guard {
        g.kill();
    }
    let stdout = if output.stdout.len() > MAX_OUTPUT_BYTES {
        String::from_utf8_lossy(&output.stdout[..MAX_OUTPUT_BYTES]).into_owned()
    } else {
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let stderr = if output.stderr.len() > MAX_OUTPUT_BYTES {
        String::from_utf8_lossy(&output.stderr[..MAX_OUTPUT_BYTES]).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    Ok((output.status.code().unwrap_or(-1), stdout, stderr))
}

pub(super) async fn run_agy_oneshot(
    agy_path: &Path,
    args: &[String],
    cwd: &Path,
    proxy: &profile::ProxyEnv,
    blocker_dir: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<CliOutput, proto::WireError> {
    let log_file = cwd.join(format!("agy-oneshot-{}.log", binary::random_hex(6)));
    let mut with_log = Vec::with_capacity(args.len() + 2);
    with_log.push("--log-file".to_string());
    with_log.push(log_file.to_string_lossy().into_owned());
    with_log.extend(args.iter().cloned());

    let (mut code, mut stdout, mut stderr) =
        run_agy_oneshot_raw(agy_path, &with_log, cwd, proxy, blocker_dir, timeout, cancel).await?;
    let log_flag_rejected = code != 0 && {
        let lower = stderr.to_ascii_lowercase();
        lower.contains("log-file")
            && (lower.contains("not defined") || lower.contains("unknown flag") || lower.contains("unrecognized"))
    };
    let log_tail = if log_flag_rejected {
        (code, stdout, stderr) =
            run_agy_oneshot_raw(agy_path, args, cwd, proxy, blocker_dir, timeout, cancel).await?;
        None
    } else {
        acp_proto::read_log_tail(&log_file, ONESHOT_LOG_TAIL_BYTES)
    };
    Ok(CliOutput {
        code,
        stdout,
        stderr,
        log_tail,
    })
}

pub(super) fn parse_models_stdout(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // 跳过 glog 诊断行与表头
        if line.starts_with('[')
            || (line.len() > 6
                && matches!(line.as_bytes()[0], b'I' | b'W' | b'E' | b'F')
                && line.as_bytes()[1..5].iter().all(u8::is_ascii_digit))
        {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(id) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let lower = id.to_ascii_lowercase();
        if !lower.starts_with("gemini-")
            && !lower.starts_with("claude-")
            && !lower.starts_with("gpt-oss-")
        {
            continue;
        }
        let name = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        out.push(json!({ "id": id, "displayName": name }));
    }
    out
}

pub(super) async fn list_models(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let account_id = context.account()?.to_string();
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let record = context
        .shared
        .callbacks
        .store_get("antigravity".into(), account_id.clone())
        .await?;
    let gemini_dir = profile::account_dir(&account_id)?;
    let before = profile::seed_token_file(&gemini_dir, &record["secret"], false)?;
    let proxy = profile::resolve_proxy_env(context)?;

    let work = tempfile::Builder::new()
        .prefix("a2a-agy-models-")
        .tempdir()
        .map_err(|_| proto::WireError::with_code("无法创建临时工作目录", "internal"))?;
    let blockers = create_browser_blocker_dir(work.path())?;
    let args = vec![format!("--gemini_dir={}", gemini_dir.display()), "models".into()];
    let out = run_agy_oneshot(
        &agy.path,
        &args,
        work.path(),
        &proxy,
        &blockers,
        MODELS_TIMEOUT,
        &context.shared.cancel,
    )
    .await?;

    if out.code != 0 {
        let combined = format!("{}\n{}", out.stderr, out.stdout);
        return Err(acp_proto::classify_agy_error_with_log(
            &combined,
            out.log_tail.as_deref(),
        ));
    }
    let models = parse_models_stdout(&out.stdout);
    let refreshed_patch = profile::read_token_file(&gemini_dir)
        .ok()
        .flatten()
        .filter(|after| profile::token_advanced(&before, after))
        .map(|after| after.to_patch());
    Ok(json!({ "models": models, "refreshedToken": refreshed_patch }))
}

pub(super) async fn query_usage(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let account_id = context.account()?.to_string();
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let record = context
        .shared
        .callbacks
        .store_get("antigravity".into(), account_id.clone())
        .await?;
    let gemini_dir = profile::account_dir(&account_id)?;
    let before = profile::seed_token_file(&gemini_dir, &record["secret"], false)?;
    let proxy = profile::resolve_proxy_env(context)?;

    let work = tempfile::Builder::new()
        .prefix("a2a-agy-usage-")
        .tempdir()
        .map_err(|_| proto::WireError::with_code("无法创建临时工作目录", "internal"))?;
    let blockers = create_browser_blocker_dir(work.path())?;

    // 优先调用 `agy --gemini_dir=<dir> usage --json`（1.5+ 原生子命令）；旧版回退 `-p /usage --output-format json`。
    let args = vec![
        format!("--gemini_dir={}", gemini_dir.display()),
        "usage".into(),
        "--json".into(),
    ];
    let mut out = run_agy_oneshot(
        &agy.path,
        &args,
        work.path(),
        &proxy,
        &blockers,
        USAGE_TIMEOUT,
        &context.shared.cancel,
    )
    .await?;

    let needs_legacy_fallback = out.code != 0 && {
        let combined = format!("{}\n{}", out.stderr, out.stdout).to_ascii_lowercase();
        combined.contains("unknown command")
            || combined.contains("flag provided but not defined")
            || combined.contains("unrecognized")
    };
    if needs_legacy_fallback {
        acp_proto::write_agent_workspace(work.path(), true)?;
        let legacy_args = vec![
            format!("--gemini_dir={}", gemini_dir.display()),
            "-p".into(),
            "/usage".into(),
            "--output-format".into(),
            "json".into(),
            "--agent".into(),
            acp_proto::AGENT_NAME.into(),
            "--print-timeout".into(),
            "20s".into(),
        ];
        out = run_agy_oneshot(
            &agy.path,
            &legacy_args,
            work.path(),
            &proxy,
            &blockers,
            USAGE_TIMEOUT,
            &context.shared.cancel,
        )
        .await?;
    }

    let report = parse_usage_json(&out.stdout);
    if out.code != 0 {
        if let Some(ref val) = report {
            let err_msg = val["error"]
                .as_str()
                .or_else(|| val["response"].as_str())
                .unwrap_or("");
            if !err_msg.is_empty() {
                return Err(acp_proto::classify_agy_error_with_log(
                    err_msg,
                    out.log_tail.as_deref(),
                ));
            }
        }
        let combined = format!("{}\n{}", out.stderr, out.stdout);
        return Err(acp_proto::classify_agy_error_with_log(
            &combined,
            out.log_tail.as_deref(),
        ));
    }
    let parsed = report.ok_or_else(|| {
        proto::WireError::with_code("官方 Antigravity CLI 返回的额度格式无法解析", "antigravity_upstream")
    })?;
    let groups = extract_usage_groups(&parsed).ok_or_else(|| {
        let err_msg = parsed["error"]
            .as_str()
            .or_else(|| parsed["response"].as_str())
            .unwrap_or("agy usage returned no quota groups");
        acp_proto::classify_agy_error_with_log(err_msg, out.log_tail.as_deref())
    })?;
    let normalized_groups = normalize_usage_groups(&groups);

    // 1) 通过官方 ACP 握手读取 `_meta.antigravity.tier`（零 token 消耗，覆盖 Free / Pro / Ultra 5X / Ultra 20X 全部档位）。
    // 使用独立临时目录副本避免触碰或锁定账号主目录会话库。
    let tier = probe_acp_tier(
        &agy.path,
        &gemini_dir,
        work.path(),
        &proxy,
        &blockers,
        &context.shared.cancel,
    )
    .await;

    // 2) 非免费版或档位未拿到时，再顺带查一次官方 `/credits`（零 token 消耗）补充 AI Credits 与兜底套餐名。
    let credits = if tier.as_ref().is_some_and(is_free_tier) {
        None
    } else {
        let credits_profile = work.path().join("credits-profile");
        let credits_dir = if copy_token_to_temp_profile(&gemini_dir, &credits_profile) {
            credits_profile
        } else {
            gemini_dir.clone()
        };
        let credits_args = vec![
            format!("--gemini_dir={}", credits_dir.display()),
            "-p".into(),
            "/credits".into(),
            "--output-format".into(),
            "json".into(),
            "--print-timeout".into(),
            "12s".into(),
        ];
        match run_agy_oneshot(
            &agy.path,
            &credits_args,
            work.path(),
            &proxy,
            &blockers,
            CREDITS_TIMEOUT,
            &context.shared.cancel,
        )
        .await
        {
            Ok(res) if res.code == 0 => parse_usage_json(&res.stdout)
                .and_then(|val| extract_credits_data(&val)),
            Ok(res) => {
                let combined = format!("{}\n{}", res.stderr, res.stdout).to_ascii_lowercase();
                if combined.contains("no credit information is available for this account") {
                    Some(json!({ "paidTierMissing": true }))
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    };

    let refreshed_patch = profile::read_token_file(&gemini_dir)
        .ok()
        .flatten()
        .filter(|after| profile::token_advanced(&before, after))
        .map(|after| after.to_patch());
    Ok(json!({
        "summary": { "groups": normalized_groups },
        "tier": tier,
        "credits": credits,
        "raw": parsed,
        "refreshedToken": refreshed_patch,
    }))
}

fn copy_token_to_temp_profile(src_gemini_dir: &Path, dst_gemini_dir: &Path) -> bool {
    let src = profile::token_path(src_gemini_dir);
    let dst = profile::token_path(dst_gemini_dir);
    let Some(parent) = dst.parent() else {
        return false;
    };
    if profile::ensure_private_dir(parent).is_err() {
        return false;
    }
    std::fs::copy(&src, &dst).is_ok()
}

fn extract_acp_tier(session_res: &Value) -> Option<Value> {
    let tier = session_res.pointer("/_meta/antigravity/tier")?;
    let obj = tier.as_object()?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if id.is_none() && name.is_none() {
        return None;
    }
    let mut out = serde_json::Map::new();
    if let Some(v) = id {
        out.insert("id".into(), json!(v));
    }
    if let Some(v) = name {
        out.insert("name".into(), json!(v));
    }
    if let Some(uri) = obj
        .get("upgradeUri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("upgradeUri".into(), json!(uri));
    }
    Some(Value::Object(out))
}

fn is_free_tier(tier: &Value) -> bool {
    let combined = format!(
        "{} {}",
        tier["id"].as_str().unwrap_or(""),
        tier["name"].as_str().unwrap_or("")
    )
    .to_ascii_lowercase();
    let paid = ["pro", "ultra", "helium", "premium", "advanced", "enterprise"]
        .iter()
        .any(|k| combined.contains(k));
    !paid && (combined.contains("free") || combined.contains("starter"))
}

async fn probe_acp_tier(
    agy_path: &Path,
    gemini_dir: &Path,
    work_dir: &Path,
    proxy: &profile::ProxyEnv,
    blocker_dir: &Path,
    cancel: &CancellationToken,
) -> Option<Value> {
    if cancel.is_cancelled() {
        return None;
    }
    let tier_profile = work_dir.join("tier-profile");
    if !copy_token_to_temp_profile(gemini_dir, &tier_profile) {
        return None;
    }
    let log_file = work_dir.join("agy-tier.log");
    let mut cmd = tokio::process::Command::new(agy_path);
    cmd.current_dir(work_dir)
        .arg("acp")
        .arg("--stdio")
        .arg("--disable-telemetry")
        .arg("--include-default-customizations=false")
        .arg("--log-file")
        .arg(&log_file)
        .arg(format!("--gemini_dir={}", tier_profile.display()))
        .kill_on_drop(true)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    profile::apply_child_env(&mut cmd, proxy);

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

    let mut child = cmd.spawn().ok()?;
    let guard = ProcessGuard::new(&child).ok();
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        if let Some(g) = &guard {
            g.kill();
        }
        let _ = child.start_kill();
        return None;
    };
    let conn = acp_proto::AcpConn::spawn(stdin, stdout, mcp::SessionMcpState::new(Vec::new()));

    let probe = async {
        conn.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": { "name": "agent2api", "version": env!("CARGO_PKG_VERSION") },
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
            Some(Duration::from_secs(10)),
        )
        .await
        .ok()?;
        let session = conn
            .request(
                "session/new",
                json!({
                    "cwd": work_dir.to_string_lossy(),
                    "mcpServers": [],
                }),
                Some(Duration::from_secs(15)),
            )
            .await
            .ok()?;
        extract_acp_tier(&session)
    };

    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        res = tokio::time::timeout(TIER_PROBE_TIMEOUT, probe) => res.ok().flatten(),
    };
    if let Some(g) = &guard {
        g.kill();
    }
    let _ = child.start_kill();
    result
}

fn parse_usage_json(stdout: &str) -> Option<Value> {
    let trimmed = stdout.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return Some(val);
    }
    // 跳过前置诊断行，尝试从首个 `{` 开始解析
    let start = trimmed.find('{')?;
    serde_json::from_str::<Value>(&trimmed[start..]).ok()
}

fn extract_usage_groups(parsed: &Value) -> Option<Value> {
    if let Some(groups) = parsed.pointer("/command/data/groups").filter(|v| v.is_array()) {
        return Some(groups.clone());
    }
    if let Some(groups) = parsed.pointer("/data/groups").filter(|v| v.is_array()) {
        return Some(groups.clone());
    }
    if let Some(groups) = parsed.get("groups").filter(|v| v.is_array()) {
        return Some(groups.clone());
    }
    None
}

fn normalize_usage_groups(groups: &Value) -> Value {
    let Some(items) = groups.as_array() else {
        return json!([]);
    };
    let mut out = Vec::with_capacity(items.len());
    for group in items {
        let mut obj = group.as_object().cloned().unwrap_or_default();
        if obj
            .get("displayName")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            if let Some(name) = obj
                .get("display_name")
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("displayName".into(), json!(name));
            }
        }
        if let Some(buckets) = obj.get("buckets").and_then(Value::as_array) {
            let mut norm_buckets = Vec::with_capacity(buckets.len());
            for bucket in buckets {
                let mut b = bucket.as_object().cloned().unwrap_or_default();
                if b.get("bucketId")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
                {
                    if let Some(id) = b
                        .get("bucket_id")
                        .or_else(|| b.get("id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        b.insert("bucketId".into(), json!(id));
                    }
                }
                if b.get("displayName")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
                {
                    if let Some(name) = b
                        .get("display_name")
                        .or_else(|| b.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        b.insert("displayName".into(), json!(name));
                    }
                }
                if b.get("remainingFraction").is_none() {
                    if let Some(frac) = b.get("remaining_fraction").cloned() {
                        b.insert("remainingFraction".into(), frac);
                    }
                }
                if b.get("remainingAmount").is_none() {
                    if let Some(amt) = b.get("remaining_amount").cloned() {
                        b.insert("remainingAmount".into(), amt);
                    }
                }
                if b.get("resetTime").is_none() {
                    if let Some(reset) = b.get("reset_time").cloned() {
                        b.insert("resetTime".into(), reset);
                    }
                }
                norm_buckets.push(Value::Object(b));
            }
            obj.insert("buckets".into(), Value::Array(norm_buckets));
        }
        out.push(Value::Object(obj));
    }
    Value::Array(out)
}

fn extract_credits_data(parsed: &Value) -> Option<Value> {
    let data = parsed
        .pointer("/command/data")
        .or_else(|| parsed.pointer("/data"))
        .unwrap_or(parsed);
    let obj = data.as_object()?;
    let credits = obj
        .get("remaining_credits")
        .or_else(|| obj.get("remainingCredits"))
        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
        .filter(|n| n.is_finite() && *n >= 0.0);
    let plan = obj
        .get("plan_name")
        .or_else(|| obj.get("planName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if credits.is_none() && plan.is_none() {
        return None;
    }
    let mut out = serde_json::Map::new();
    if let Some(amount) = credits {
        out.insert("remainingCredits".into(), json!(amount));
    }
    if let Some(plan_name) = plan {
        out.insert("planName".into(), json!(plan_name));
    }
    Some(Value::Object(out))
}

/// 由官方 `agy` 自身执行令牌续期并回读最新凭证，彻底告别自拼 Google OAuth 续期请求。
pub(super) async fn refresh_token(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let account_id = context.account()?.to_string();
    let force = params["force"] == true;
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let record = context
        .shared
        .callbacks
        .store_get("antigravity".into(), account_id.clone())
        .await?;
    let gemini_dir = profile::account_dir(&account_id)?;
    let proxy = profile::resolve_proxy_env(context)?;

    let work = tempfile::Builder::new()
        .prefix("a2a-agy-refresh-")
        .tempdir()
        .map_err(|_| proto::WireError::with_code("无法创建临时工作目录", "internal"))?;
    let blockers = create_browser_blocker_dir(work.path())?;

    // 强制续期在临时隔离目录执行：避免续期途中遭遇代理/网络失败时，把账号主目录里仍然有效的
    // 磁盘令牌覆写成空 access_token，进而干扰同账号常驻的 `agy acp` 会话或并发查余额。
    let run_dir = if force {
        let dir = work.path().join("refresh-profile");
        profile::ensure_private_dir(&dir)?;
        dir
    } else {
        gemini_dir.clone()
    };
    let before = profile::seed_token_file(&run_dir, &record["secret"], force)?;
    let args = vec![format!("--gemini_dir={}", run_dir.display()), "models".into()];
    let out = run_agy_oneshot(
        &agy.path,
        &args,
        work.path(),
        &proxy,
        &blockers,
        MODELS_TIMEOUT,
        &context.shared.cancel,
    )
    .await?;

    if out.code != 0 {
        let combined = format!("{}\n{}", out.stderr, out.stdout);
        return Err(acp_proto::classify_agy_error_with_log(
            &combined,
            out.log_tail.as_deref(),
        ));
    }
    let after = profile::read_token_file(&run_dir)?
        .ok_or_else(|| proto::WireError::with_code("官方 agy 续期后未读取到凭据文件", "antigravity_credentials"))?;
    if after.access_token.is_empty() {
        return Err(proto::WireError::with_code(
            "官方 agy 续期未返回有效访问令牌，请重新登录",
            "antigravity_credentials",
        ));
    }
    if force {
        profile::write_token_snapshot(&gemini_dir, &after, false)?;
        context.shared.antigravity_acp.evict_account(&account_id);
    }
    Ok(json!({
        "token": after.to_patch(),
        "advanced": profile::token_advanced(&before, &after),
    }))
}

/// 校验用户手工粘贴的旧 `refreshToken` 或 `antigravity-oauth-token` JSON：
/// 仅写入临时隔离目录并交给官方 `agy models` 校验与换发新鲜令牌，完成后立即删除临时目录。
pub(super) async fn verify_import(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let custom_agy = params["agyPath"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let proxy = profile::resolve_proxy_env(context)?;

    let temp = tempfile::Builder::new()
        .prefix("a2a-agy-import-")
        .tempdir()
        .map_err(|_| proto::WireError::with_code("无法创建导入校验临时目录", "internal"))?;
    let prof_dir = temp.path().join("profile");
    profile::ensure_private_dir(&prof_dir)?;
    let blockers = create_browser_blocker_dir(temp.path())?;

    if let Some(raw_json) = params["nativeToken"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        let snap = profile::parse_native_token_text(raw_json).ok_or_else(|| {
            proto::WireError::with_code(
                "粘贴的凭据不是有效的 Antigravity CLI 令牌格式（需要包含 refresh_token）",
                "bad_params",
            )
        })?;
        if !snap.has_refresh() {
            return Err(proto::WireError::with_code(
                "凭据缺少 refresh_token，无法长期续期",
                "bad_params",
            ));
        }
        profile::seed_token_file(&prof_dir, &snap.to_patch(), true)?;
    } else if let Some(refresh) = params["refreshToken"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        profile::seed_token_file(&prof_dir, &json!({ "refreshToken": refresh }), true)?;
    } else {
        return Err(proto::WireError::with_code("缺少需要校验的凭据内容", "bad_params"));
    }

    let args = vec![format!("--gemini_dir={}", prof_dir.display()), "models".into()];
    let out = run_agy_oneshot(
        &agy.path,
        &args,
        temp.path(),
        &proxy,
        &blockers,
        MODELS_TIMEOUT,
        &context.shared.cancel,
    )
    .await?;

    if out.code != 0 {
        let combined = format!("{}\n{}", out.stderr, out.stdout);
        return Err(acp_proto::classify_agy_error_with_log(
            &combined,
            out.log_tail.as_deref(),
        ));
    }
    let verified = profile::read_token_file(&prof_dir)?.ok_or_else(|| {
        proto::WireError::with_code("官方 agy 校验通过但未写入有效凭据", "antigravity_credentials")
    })?;
    if !verified.has_refresh() || verified.access_token.is_empty() {
        return Err(proto::WireError::with_code(
            "官方 agy 校验未得到完整令牌，请重新获取凭据或使用官方登录",
            "antigravity_credentials",
        ));
    }
    let models = parse_models_stdout(&out.stdout);
    Ok(json!({
        "token": verified.to_patch(),
        "models": models,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_models_output_and_ignores_glog_lines() {
        let stdout = "\
I1204 17:30:00.123456 1234 main.go:10] loading cache
gemini-4-neon-high     Gemini 4 Neon (High)
claude-sonnet-4-6      Claude Sonnet 4.6
gpt-oss-120b-medium    GPT-OSS 120B (Medium)
";
        let rows = parse_models_stdout(stdout);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["id"], "gemini-4-neon-high");
        assert_eq!(rows[0]["displayName"], "Gemini 4 Neon (High)");
        assert_eq!(rows[1]["id"], "claude-sonnet-4-6");
        assert_eq!(rows[2]["id"], "gpt-oss-120b-medium");
    }

    #[test]
    fn extracts_usage_groups_from_both_formats() {
        let v1 = json!({
            "status": "SUCCESS",
            "command": { "name": "usage", "data": { "groups": [{
                "name": "Gemini",
                "buckets": [{
                    "id": "gemini-5h",
                    "name": "5 Hours",
                    "window": "5h",
                    "remaining_fraction": 0.72,
                    "reset_time": "2026-12-04T15:00:00Z"
                }]
            }] } }
        });
        let groups = extract_usage_groups(&v1).expect("groups");
        let norm = normalize_usage_groups(&groups);
        assert_eq!(norm[0]["displayName"], "Gemini");
        assert_eq!(norm[0]["buckets"][0]["bucketId"], "gemini-5h");
        assert_eq!(norm[0]["buckets"][0]["remainingFraction"], 0.72);
        assert_eq!(norm[0]["buckets"][0]["resetTime"], "2026-12-04T15:00:00Z");

        let v2 = json!({ "groups": [{ "displayName": "Gemini", "buckets": [] }] });
        assert!(extract_usage_groups(&v2).is_some());

        let credits_payload = json!({
            "status": "SUCCESS",
            "command": {
                "name": "credits",
                "data": { "remaining_credits": 250, "plan_name": "Google AI Pro" }
            }
        });
        let credits = extract_credits_data(&credits_payload).expect("credits");
        assert_eq!(credits["remainingCredits"], 250.0);
        assert_eq!(credits["planName"], "Google AI Pro");
    }

    #[test]
    fn extracts_acp_tier_meta_and_classifies_free_tier() {
        let pro = json!({
            "sessionId": "s1",
            "_meta": {
                "antigravity": {
                    "tier": {
                        "id": "g1-pro-tier",
                        "name": "Google AI Pro",
                        "upgradeUri": "https://one.google.com/ai"
                    }
                }
            }
        });
        let tier = extract_acp_tier(&pro).expect("pro tier");
        assert_eq!(tier["id"], "g1-pro-tier");
        assert_eq!(tier["name"], "Google AI Pro");
        assert!(!is_free_tier(&tier));

        let free = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "id": "free-tier", "name": "Antigravity Free" }
                }
            }
        });
        let free_tier = extract_acp_tier(&free).expect("free tier");
        assert!(is_free_tier(&free_tier));

        let ultra_lite = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "id": "g1-ultra-lite-tier", "name": "Google AI Ultra" }
                }
            }
        });
        let ul_tier = extract_acp_tier(&ultra_lite).expect("ultra lite tier");
        assert!(!is_free_tier(&ul_tier));
    }
}
