//! 官方 `agy` 额度查询与套餐档位探测：
//! 1. 全局串行排队：多账号同时刷新额度时一次仅运行一个 `agy` 查额度进程，防止并发拉起大量进程吃满 CPU；
//! 2. 轻量无历史目录：未临近令牌续期窗口（>15 分钟）时，在只包含凭据和轻量配置、不含 `conversations/` 与 `brain/` 的
//!    临时目录中运行 `agy usage --json`，避免 `agy` 启动后台时全盘扫描成千上万条历史会话导致 CPU 飙升；
//!    干净目录读取失败（超时除外）自动兜底回账号主目录重跑，绝不误报失效；
//! 3. 精准区分“查额度受限但对话可用”：若 `agy usage` 返回账号资格拒绝但 ACP 握手能读出有效套餐（如 Ultra 5X），
//!    返回温和的 `usage_unavailable` 提示而非误判账号不可用。

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::super::context::Context;
use super::super::super::process_guard::ProcessGuard;
use super::cli::{create_browser_blocker_dir, run_agy_oneshot, CliOutput};
use super::{acp_proto, binary, mcp, profile};

const USAGE_TIMEOUT: Duration = Duration::from_secs(25);
const TIER_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const CREDITS_TIMEOUT: Duration = Duration::from_secs(15);
const USAGE_DIR_RENEW_LEAD_MS: i64 = 15 * 60 * 1000;

/// 轻量化查额度目录需要随凭据一起投影的配置文件名（刻意排除 conversations/ 与 brain/）。
const LIGHTWEIGHT_CONFIG_FILES: &[&str] = &[
    "antigravity-oauth-token",
    "settings.json",
    "installation_id",
    "jetski_state.pbtxt",
];

fn usage_serial_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

fn is_token_renew_due(snap: &profile::TokenSnapshot, now_ms: i64) -> bool {
    if snap.access_token.trim().is_empty() {
        return true;
    }
    let Some(expires_at) = snap.expires_at_ms.filter(|at| *at > 0) else {
        return true;
    };
    expires_at.saturating_sub(now_ms) < USAGE_DIR_RENEW_LEAD_MS
}

/// 复制凭据与少量静态配置到无历史对话的临时目录，避免 `agy usage` 扫描账号主目录下积累的大量会话文件。
fn prepare_clean_usage_profile(src_gemini_dir: &Path, dst_gemini_dir: &Path) -> bool {
    let src_sub = src_gemini_dir.join("antigravity-cli");
    let dst_sub = dst_gemini_dir.join("antigravity-cli");
    if profile::ensure_private_dir(&dst_sub).is_err() {
        return false;
    }
    let src_token = profile::token_path(src_gemini_dir);
    let dst_token = profile::token_path(dst_gemini_dir);
    if std::fs::copy(&src_token, &dst_token).is_err() {
        return false;
    }
    for name in LIGHTWEIGHT_CONFIG_FILES.iter().skip(1) {
        let src_file = src_sub.join(name);
        if src_file.is_file() {
            let _ = std::fs::copy(&src_file, dst_sub.join(name));
        }
    }
    true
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

fn needs_legacy_usage_fallback(out: &CliOutput) -> bool {
    if out.code == 0 {
        return false;
    }
    let combined = format!("{}\n{}", out.stderr, out.stdout).to_ascii_lowercase();
    combined.contains("unknown command")
        || combined.contains("flag provided but not defined")
        || combined.contains("unrecognized")
}

async fn run_usage_command_on_dir(
    agy_path: &Path,
    target_dir: &Path,
    work_dir: &Path,
    proxy: &profile::ProxyEnv,
    blockers: &Path,
    allow_legacy_fallback: bool,
    cancel: &CancellationToken,
) -> Result<CliOutput, proto::WireError> {
    let args = vec![
        format!("--gemini_dir={}", target_dir.display()),
        "usage".into(),
        "--json".into(),
    ];
    let mut out = run_agy_oneshot(
        agy_path,
        &args,
        work_dir,
        proxy,
        blockers,
        USAGE_TIMEOUT,
        cancel,
    )
    .await?;

    if allow_legacy_fallback && needs_legacy_usage_fallback(&out) {
        acp_proto::write_agent_workspace(work_dir, true)?;
        let legacy_args = vec![
            format!("--gemini_dir={}", target_dir.display()),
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
            agy_path,
            &legacy_args,
            work_dir,
            proxy,
            blockers,
            USAGE_TIMEOUT,
            cancel,
        )
        .await?;
    }
    Ok(out)
}

fn is_valid_usage_output(out: &CliOutput) -> bool {
    out.code == 0
        && parse_usage_json(&out.stdout)
            .as_ref()
            .and_then(extract_usage_groups)
            .is_some()
}

fn friendly_tier_label(tier: &Value) -> String {
    let id = tier["id"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    let name = tier["name"].as_str().unwrap_or("").trim();
    match id.as_str() {
        "g1-ultra-lite-tier" => "Ultra 5X".into(),
        "g1-ultra-tier" => "Ultra 20X".into(),
        "g1-pro-tier" => "Pro".into(),
        "free-tier" => "Free".into(),
        _ if !name.is_empty() => name.chars().take(80).collect(),
        _ => tier["id"].as_str().unwrap_or("").trim().to_string(),
    }
}

fn is_account_eligibility_refusal(raw_text: &str, classified: &proto::WireError) -> bool {
    let code = classified.code.as_deref().unwrap_or("");
    if !code.contains("antigravity_eligibility") {
        return false;
    }
    let lower = raw_text.to_ascii_lowercase();
    let is_region_block = lower.contains("unsupported country")
        || lower.contains("unsupported region")
        || lower.contains("user location is not supported");
    !is_region_block
        && (lower.contains("not eligible")
            || lower.contains("ineligible")
            || lower.contains("eligibility"))
}

pub(super) async fn query_usage(
    context: &mut Context,
    params: &Value,
) -> Result<Value, proto::WireError> {
    let account_id = context.account()?.to_string();
    let custom_agy = params["agyPath"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let agy = binary::discover(custom_agy)?;
    let record = context
        .shared
        .callbacks
        .store_get("antigravity".into(), account_id.clone())
        .await?;
    let gemini_dir = profile::account_dir(&account_id)?;
    let before = profile::seed_token_file(&gemini_dir, &record["secret"], false)?;
    let effective_snap = profile::read_token_file(&gemini_dir)
        .ok()
        .flatten()
        .unwrap_or_else(|| before.clone());
    let proxy = profile::resolve_proxy_env(context)?;

    // 全局排队：同一时刻最多执行一个 agy 查额度任务，防止多账号并发刷新吃满 CPU。
    let _serial_guard = tokio::select! {
        biased;
        _ = context.shared.cancel.cancelled() => {
            return Err(proto::WireError::with_code("Antigravity 额度查询已取消", "aborted"));
        }
        guard = usage_serial_lock().lock() => guard,
    };

    let work = tempfile::Builder::new()
        .prefix("a2a-agy-usage-")
        .tempdir()
        .map_err(|_| proto::WireError::with_code("无法创建临时工作目录", "internal"))?;
    let blockers = create_browser_blocker_dir(work.path())?;

    let now_ms = crate::server::logging::now_ms();
    let renew_due = is_token_renew_due(&effective_snap, now_ms);
    let clean_profile = work.path().join("usage-profile");
    let use_clean_dir = !renew_due && prepare_clean_usage_profile(&gemini_dir, &clean_profile);

    let mut used_clean_dir = false;
    let out = if use_clean_dir {
        match run_usage_command_on_dir(
            &agy.path,
            &clean_profile,
            work.path(),
            &proxy,
            &blockers,
            false,
            &context.shared.cancel,
        )
        .await
        {
            Ok(clean_out) if is_valid_usage_output(&clean_out) => {
                used_clean_dir = true;
                clean_out
            }
            // 超时或取消不重复执行，避免加倍等待；其余任何异常都安全回退到账号主目录重试。
            Err(err)
                if err
                    .code
                    .as_deref()
                    .is_some_and(|c| c == "aborted" || c.contains("antigravity_transient")) =>
            {
                return Err(err);
            }
            _ => {
                run_usage_command_on_dir(
                    &agy.path,
                    &gemini_dir,
                    work.path(),
                    &proxy,
                    &blockers,
                    true,
                    &context.shared.cancel,
                )
                .await?
            }
        }
    } else {
        run_usage_command_on_dir(
            &agy.path,
            &gemini_dir,
            work.path(),
            &proxy,
            &blockers,
            true,
            &context.shared.cancel,
        )
        .await?
    };

    // 若干净目录成功且期间 agy 刷新了令牌，同步回写至账号主目录以便后续复用与入库。
    if used_clean_dir {
        if let Ok(Some(clean_after)) = profile::read_token_file(&clean_profile) {
            if profile::token_advanced(&effective_snap, &clean_after) {
                let _ = profile::write_token_snapshot(&gemini_dir, &clean_after, false);
            }
        }
    }

    let report = parse_usage_json(&out.stdout);
    if out.code != 0 {
        let raw_err = report
            .as_ref()
            .and_then(|val| {
                val["error"]
                    .as_str()
                    .or_else(|| val["response"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("{}\n{}", out.stderr, out.stdout));
        let classified = acp_proto::classify_agy_error_with_log(&raw_err, out.log_tail.as_deref());
        if is_account_eligibility_refusal(&raw_err, &classified) {
            if let Some(tier) = probe_acp_tier(
                &agy.path,
                &gemini_dir,
                work.path(),
                &proxy,
                &blockers,
                &context.shared.cancel,
            )
            .await
            {
                let label = friendly_tier_label(&tier);
                let plan_note = if label.is_empty() {
                    String::new()
                } else {
                    format!("（{label}）")
                };
                return Err(proto::WireError::with_code(
                    format!(
                        "官方 agy 额度查询命令报告该账号不符合资格，但该账号套餐{plan_note}可正常对话；这是官方查询命令对部分档位的限制，不影响正常使用，如需查看额度请在终端运行官方 agy 并输入 /usage"
                    ),
                    format!(
                        "provider_http:{}",
                        json!({ "status": 403, "code": "usage_unavailable" })
                    ),
                ));
            }
        }
        return Err(classified);
    }

    let parsed = report.ok_or_else(|| {
        proto::WireError::with_code(
            "官方 Antigravity CLI 返回的额度格式无法解析",
            "antigravity_upstream",
        )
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
            Ok(res) if res.code == 0 => {
                parse_usage_json(&res.stdout).and_then(|val| extract_credits_data(&val))
            }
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
    let start = trimmed.find('{')?;
    serde_json::from_str::<Value>(&trimmed[start..]).ok()
}

fn extract_usage_groups(parsed: &Value) -> Option<Value> {
    if let Some(groups) = parsed
        .pointer("/command/data/groups")
        .filter(|v| v.is_array())
    {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_usage_profile_copies_only_auth_and_config_without_conversations() {
        let src = tempfile::tempdir().expect("src");
        let dst = tempfile::tempdir().expect("dst");
        let agy_src = src.path().join("antigravity-cli");
        std::fs::create_dir_all(agy_src.join("conversations")).unwrap();
        std::fs::create_dir_all(agy_src.join("brain").join("sess-1")).unwrap();
        std::fs::write(agy_src.join("antigravity-oauth-token"), b"{\"token\":{}}").unwrap();
        std::fs::write(agy_src.join("settings.json"), b"{}").unwrap();
        std::fs::write(agy_src.join("conversations").join("sess-1.db"), b"heavy").unwrap();
        std::fs::write(agy_src.join("brain").join("sess-1").join("out.txt"), b"heavy").unwrap();

        assert!(prepare_clean_usage_profile(src.path(), dst.path()));
        let agy_dst = dst.path().join("antigravity-cli");
        assert!(agy_dst.join("antigravity-oauth-token").is_file());
        assert!(agy_dst.join("settings.json").is_file());
        assert!(!agy_dst.join("conversations").exists());
        assert!(!agy_dst.join("brain").exists());
    }

    #[test]
    fn token_renew_due_triggers_within_15_minutes_or_missing_expiry() {
        let now = 1_800_000_000_000_i64;
        let fresh = profile::TokenSnapshot {
            access_token: "ya29.ok".into(),
            expires_at_ms: Some(now + 40 * 60 * 1000),
            ..Default::default()
        };
        assert!(!is_token_renew_due(&fresh, now));

        let expiring = profile::TokenSnapshot {
            access_token: "ya29.soon".into(),
            expires_at_ms: Some(now + 10 * 60 * 1000),
            ..Default::default()
        };
        assert!(is_token_renew_due(&expiring, now));

        let unknown = profile::TokenSnapshot {
            access_token: "ya29.unknown".into(),
            expires_at_ms: None,
            ..Default::default()
        };
        assert!(is_token_renew_due(&unknown, now));
    }

    #[test]
    fn distinguishes_account_eligibility_from_region_block() {
        let elig_raw = "Error: Account ineligible for Antigravity";
        let elig_err = acp_proto::classify_agy_error(elig_raw);
        assert!(is_account_eligibility_refusal(elig_raw, &elig_err));

        let region_raw = "FAILED_PRECONDITION (code 400): User location is not supported for the API use.";
        let region_err = acp_proto::classify_agy_error(region_raw);
        assert!(!is_account_eligibility_refusal(region_raw, &region_err));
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
        assert_eq!(friendly_tier_label(&tier), "Pro");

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
        assert_eq!(friendly_tier_label(&ul_tier), "Ultra 5X");
    }
}
