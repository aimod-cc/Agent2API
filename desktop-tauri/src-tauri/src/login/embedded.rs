//! 内嵌 WebView 登录窗口、系统浏览器拉起、Cookie 读取与回调提交。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use super::{
    clear_active_login, emit_login_state, host_allowed, is_login_callback, is_loopback_host,
    kuku_cookie_header, kuku_log_bduss_candidates, kuku_sms_script, login_is_current_for,
    login_window_label, poll_once, social_restore_script, submit_kuku_login, task_gone,
    LoginState, LoginTarget, PollOutcome, LOGIN_TIMEOUT, POLL_INTERVAL,
};
use crate::login_profile::LoginProfile;
use crate::state::ActiveLogin;

/// 系统浏览器模式：浏览器与登录页共享登录态，完成后仍由后端轮询判定。
/// 用户关掉浏览器不影响等待（登录可能已完成）。
pub(super) async fn open_external(
    app: &AppHandle,
    target: &LoginTarget,
    auth_url: &str,
    edition_label: &str,
    login_state: &str,
) -> Result<serde_json::Value, String> {
    if std::env::var("WORKBUDDY_SKIP_OPEN_BROWSER").as_deref() != Ok("1") {
        open_in_browser(auth_url)?;
    }
    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(POLL_INTERVAL).await;
        // 已被取消（关弹窗/点取消）：停止轮询，不当作错误
        if !login_is_current_for(app, login_state, target) {
            return Ok(json!({ "ok": false, "canceled": true }));
        }
        match poll_once(target, login_state).await {
            PollOutcome::Pending(_) => continue,
            PollOutcome::Done(payload) => {
                return Ok(json!({ "ok": true, "external": true, "payload": payload }))
            }
            PollOutcome::Failed(error, _) => {
                // 任务已落定失败（后端写进任务的终态错误）：立刻透出真实原因，
                // 不再把它盖成「等待超时」——小浣熊那条链上的「授权码已失效 /
                // state 校验失败」都是这一类。
                return Err(error);
            }
            PollOutcome::Unreachable(error) => {
                // 任务被后端清理（已取消 / 已过期，`/wait` 回 404）时直接结束，
                // 不必等满 5 分钟；其余传输层错误下一拍可能自愈，继续等。
                if task_gone(&error) {
                    return Ok(json!({ "ok": false, "canceled": true }));
                }
                eprintln!("[login] 读取登录进度失败（继续等待）: {error}");
                continue;
            }
        }
    }
    Err(format!("已打开系统浏览器完成{edition_label}登录，但等待超时（5 分钟），请重试"))
}

pub(crate) async fn run_cookie_login(
    app: &AppHandle,
    provider: &'static str,
    auth_url: &str,
    title: &str,
    flow: &str,
) -> Result<serde_json::Value, String> {
    run_cookie_login_with_proxy(app, &LoginTarget::Local, provider, auth_url, title, flow, None).await
}

pub(crate) async fn run_cookie_login_with_proxy(
    app: &AppHandle,
    target: &LoginTarget,
    provider: &'static str,
    auth_url: &str,
    title: &str,
    flow: &str,
    proxy: Option<url::Url>,
) -> Result<serde_json::Value, String> {
    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        if guard.is_some() {
            return Err("已有登录流程在进行，请先完成当前登录或等待超时".into());
        }
        *guard = Some(ActiveLogin {
            state: flow.into(),
            edition: String::new(),
            mode: "embedded".into(),
            provider: provider.into(),
            connection: target.connection().map(str::to_string),
        });
    }
    emit_login_state(app, LoginState { active: true, mode: Some("embedded".into()), edition: None, provider: Some(provider.into()) });
    let result = run_embedded_with_proxy(app, target, provider, auth_url, title, flow, false, None, false, proxy).await;
    clear_active_login(app, flow);
    result
}

/// 内嵌 WebView 模式：建独立窗口加载登录页，同时轮询后端。
///
/// `provider` 决定白名单与回调识别（小浣熊要捕获 `office-raccoon://` 深链）；
/// `title` 由调用方给出（两家窗口标题不同）。
///
/// `social_restore` 是**已经算好的结论**（调用方已按 provider 与版本收窄，见 `start`）：
/// 为 true 时注入 [`social_restore_script`] 并放行第三方域名 —— 两项必须成对生效：
/// 只注入不放行，点了 Google 登录会因导航被拦而白屏。
///
/// `kuku_phone`：**KukuAI 短信自动流程**的手机号（`Some` 时注入
/// [`kuku_sms_script`]：脚本自动填号发码、等验证码、自动登录 —— 验证码由
/// `submit_kuku_sms_code` 经 `window.eval` 写入页面变量；登录态由壳侧在
/// 等待循环里读 Cookie 存储交回，见 [`submit_kuku_login`]）。
/// `None` = 网页登录（用户手动操作，交回同样走壳侧读 Cookie）。
///
/// `start_hidden`：窗口**以隐藏状态创建**（KukuAI 短信流程用：整个登录
/// 由脚本后台完成，用户不该看到网页 —— 只有遇到图形验证码等需要人工介入
/// 的情况才由调用方把窗口亮出来，见 `start_kuku_sms` 的监视任务）。
pub(super) async fn run_embedded(
    app: &AppHandle,
    target: &LoginTarget,
    provider: &'static str,
    auth_url: &str,
    title: &str,
    login_state: &str,
    social_restore: bool,
    kuku_phone: Option<&str>,
    start_hidden: bool,
) -> Result<serde_json::Value, String> {
    run_embedded_with_proxy(app, target, provider, auth_url, title, login_state, social_restore, kuku_phone, start_hidden, None).await
}

pub(super) async fn run_embedded_with_proxy(
    app: &AppHandle,
    target: &LoginTarget,
    provider: &'static str,
    auth_url: &str,
    title: &str,
    login_state: &str,
    social_restore: bool,
    kuku_phone: Option<&str>,
    start_hidden: bool,
    proxy: Option<url::Url>,
) -> Result<serde_json::Value, String> {
    let window_label = login_window_label(login_state);
    // ── 每次登录一个独立环境（修复：第二次添加账号会看到上一个账号的登录态）──
    // Windows / Linux 用全新临时数据目录，macOS 用 `WKWebsiteDataStore::nonPersistentDataStore`
    // （`LoginProfile::apply` 按平台收口，详见 login_profile.rs）。
    //
    // Windows 刻意不开 `incognito(true)`：WebView2 的 InPrivate 模式会让 Google / GitHub
    // 之类身份提供方判为「不支持登录的浏览器」而拒绝登录，而独立数据目录已提供完整隔离；
    // macOS 的 WKWebView 会忽略 `data_directory`，必须通过 `incognito(true)` 避免落入
    // 全局共享的持久化 `defaultDataStore()`。
    let profile = LoginProfile::new()?;
    let url = url::Url::parse(auth_url).map_err(|error| format!("登录链接无效: {error}"))?;

    // ── 回调只处理一次 ────────────────────────────────────────
    // 同一个回调 URL 可能从多个来源到达（WebView2 对「导航到自定义协议」在
    // 某些路径上会先触发 NavigationStarting 再派生新窗口请求，而放行后系统
    // 处理失败还可能再来一次）。授权码是**一次性**的：第二次提交只会从上游
    // 换来 200035「已失效」，把一次成功登录变成一次失败。这个标志与源项目
    // Electron 版的 `callbackSeen` 同一用途。
    let callback_seen = Arc::new(AtomicBool::new(false));
    let login_state_owned = login_state.to_string();
    // KukuAI 登录态只交回一次（主站登录的 Cookie 检测每拍触发，
    // 成功后立刻交回；重复 POST complete 虽然幂等，但没有必要多发）。
    let kuku_submitted = Arc::new(AtomicBool::new(false));
    // KukuAI 主站方案的 Cookie 检测节拍：
    //   - **导航事件**（on_navigation）计数变化 → 下一拍立即读 cookie
    //     （用户登录时必然经过导航：跳 passport、回跳主站）；
    //   - 每 4 拍（8 秒）兜底读一次（用户登录后长时间不导航也不漏）；
    //   - 首次发现 BDUSS 后再等 4 秒才交回：登录瞬间影子 cookie
    //     （BDUSS_BFESS 等）可能尚未刷新完，立刻交回会带着旧影子值被判
    //     「未登录」（userreport errno=-6，2026-10-07 真实踩过）。
    let mut kuku_check_tick: u32 = 0;
    let kuku_nav_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut kuku_last_nav: u64 = 0;
    let nav_counter_for_check = kuku_nav_counter.clone();
    let nav_counter_for_nav = kuku_nav_counter.clone();
    let mut kuku_bduss_seen_at: Option<tokio::time::Instant> = None;
    // 交回失败后的退避（30 秒内不重复提交）：后端那次复核失败多为上游
    // 临时风控限流（同一凭证几分钟后即恢复，2026-10-07 实测对照），
    // 密集重试只会延长风控窗口。
    let mut kuku_retry_block_until: Option<tokio::time::Instant> = None;
    let mut doubaowork_submitted = false;
    let monkeycode_region = crate::server::core::providers::monkeycode::Region::from_provider_id(provider);
    let mut monkeycode_submitted = false;
    let mut deepseek_submitted = false;
    let mut deepseek_capture = crate::deepseek_login::CredentialCapture::default();

    // 导航拦截与弹窗拦截**共用同一个标志**：两种入口收到的可能是同一个回调
    // （页面先改 location、再被 WebView2 派生出一条弹窗请求），分开各一个标志
    // 就会提交两次，第二次拿到的必然是「授权码已失效」。
    let seen_for_nav = callback_seen.clone();
    let state_for_nav = login_state_owned.clone();
    let target_for_nav = target.clone();
    let seen_for_window = callback_seen.clone();
    let state_for_window = login_state_owned.clone();
    let target_for_window = target.clone();
    let is_remote = target.is_remote();

    let window = profile
        .apply(WebviewWindowBuilder::new(app, &window_label, WebviewUrl::External(url)))
        // 免去密码/地址的自动填充建议：这个窗口只用来过一次登录，填充弹层会
        // 盖住授权码。老运行时上没有 Settings4 接口，wry 会跳过它。
        .general_autofill_enabled(false)
        .title(title.to_string())
        .inner_size(1100.0, 820.0)
        .min_inner_size(760.0, 560.0)
        .visible(!start_hidden)
        .center();
    let window = match proxy {
        Some(proxy) => window.proxy_url(proxy),
        None => window,
    };

    // 恢复第三方登录入口：登录页按上游开关把 Google / GitHub / X 隐藏了，
    // 注入脚本持续摘掉那段样式（理由与边界见 social_restore_script）。
    //
    // 用 for_all_frames：目标样式在**内层 iframe** 的 head 里，只注入主 frame
    // 够不着它。脚本自身再按 hostname 限一次，避免跳去 accounts.google.com
    // 之后还在那边空转。
    //
    // KukuAI 走自己的注入脚本（仅短信自动流程需要）：
    // `kuku_phone` 非空时注入「短信自动流程」脚本（自动填号发码、等验证码、
    // 自动登录，见 `kuku_sms_script`）；`None`（网页登录）不需要脚本 ——
    // 用户手动操作，登录态由壳侧读 Cookie 存储交回（见等待循环的 kuku
    // 分支与 `submit_kuku_login`）；登录后的「会话激活」在后端做
    // （`providers/kuku/engine.rs`）。与 social_restore 互斥，按 provider 二选一。
    let window = if provider == "kuku" {
        match kuku_phone {
            Some(phone) => window.initialization_script(kuku_sms_script(phone)),
            None => window,
        }
    } else if provider == "doubaowork" {
        window.initialization_script(crate::doubaowork_login::capture_script())
    } else if social_restore {
        window.initialization_script_for_all_frames(social_restore_script())
    } else {
        window
    };

    let window = window
        // 登录页只允许在上游白名单域名之间跳转：登录页会经过 SSO 中转，
        // 若页面被注入任意跳转，凭据可能被带到第三方站点。
        //
        // ── 为什么回调必须先于白名单判定 ────────────────────────
        // `host_allowed` 对自定义协议一律 false，先判白名单就会把回调当成
        // 「非法导航」拦掉 —— 拦掉的动作与「捕获回调」在 WebView2 眼里完全相同，
        // 症状是用户明明登录成功、网关却永远等不到 code。
        //
        // ── AutoClaw 的回调为什么不在这里拦（拆家后）─────────────────
        // 它的回调落在 z.ai 登记的那四个端口上，**由插件自己绑定并收下**
        // （插件 `autoclaw/callback_server.rs`）。壳侧不能再截：截走之后插件
        // 永远收不到授权码（那条链的回调不经过网关）。因此这里只做普通导航
        // 白名单判定 —— 四个登记端口对 autoclaw 不设限（见 `allowed_hosts`）。
        .on_navigation(move |url| {
            let remote_autoclaw_callback = is_remote
                && provider == "autoclaw-intl"
                && url.scheme() == "http"
                && url.host_str().is_some_and(is_loopback_host);
            if is_login_callback(url, provider) || remote_autoclaw_callback {
                // 返回 false 即阻止这次导航（否则 WebView2 会把它交给系统：
                // 本机没注册 office-raccoon:// 时是一个错误页）。
                // 回调处理是网络动作，而本回调是同步的，因此 spawn 出去做。
                if !seen_for_nav.swap(true, Ordering::SeqCst) {
                    let login_state = state_for_nav.clone();
                    let callback_url = url.as_str().to_string();
                    let target = target_for_nav.clone();
                    tauri::async_runtime::spawn(async move {
                        submit_callback(&target, &login_state, &callback_url).await;
                    });
                }
                return false;
            }
            // KukuAI 主站登录：每次导航（含跳 passport、登录后回跳主站）
            // 计数 +1，等待循环据此立即读一次 Cookie 存储做登录检测。
            if provider == "kuku" {
                nav_counter_for_nav.fetch_add(1, Ordering::SeqCst);
            }
            host_allowed(url, provider, social_restore)
        })
        // 弹出窗口（window.open）也是回调的可能入口：有的登录页在拿到授权码后会用
        // `window.open('office-raccoon://…')` 而不是直接改 location —— 那样它就只
        // 走 NewWindowRequested，导航拦截根本看不到，用户会看到「登录成功了但网关
        // 没反应」。这里同样**先判回调再统一拒绝**：
        //   - 是我们的回调 → 拦下并提交（去重标志共用，见上）；
        //   - 其余一律 Deny —— 这与不注册本回调时的默认行为**完全一致**
        //     （wry 在没有 handler 时对每个 NewWindowRequested 都 SetHandled(true)），
        //     所以这不是「放开弹窗」，只是把回调那一种从被静默丢弃变成被接住。
        //
        // AutoClaw 的回调由插件自己收（同上），这里不再改道：顶层导航与
        // window.open 两种形态都会自然落到插件的监听端口上。
        //
        // KukuAI 主站例外：它的「登录」按钮可能以弹窗打开 passport 登录页。
        // 一律 Deny 会让用户点登录毫无反应 —— 这里**放行**（弹窗与主窗口
        // 同属一个 WebView2 数据目录、共享 Cookie 存储，弹窗里登录成功后
        // 等待循环照样能从 Cookie 读到 BDUSS）。
        .on_new_window(move |url, _features| {
            if let Some(region) = monkeycode_region {
                return if crate::monkeycode_login::allowed(&url, region) {
                    tauri::webview::NewWindowResponse::Allow
                } else {
                    tauri::webview::NewWindowResponse::Deny
                };
            }
            if provider == "deepseek-web" && crate::deepseek_login::allowed(&url) {
                return tauri::webview::NewWindowResponse::Allow;
            }
            if provider == "doubaowork" && crate::doubaowork_login::allowed(&url) {
                return tauri::webview::NewWindowResponse::Allow;
            }
            if provider == "kuku" {
                return tauri::webview::NewWindowResponse::Allow;
            }
            let remote_autoclaw_callback = is_remote
                && provider == "autoclaw-intl"
                && url.scheme() == "http"
                && url.host_str().is_some_and(is_loopback_host);
            if (is_login_callback(&url, provider) || remote_autoclaw_callback) && !seen_for_window.swap(true, Ordering::SeqCst) {
                let login_state = state_for_window.clone();
                let callback_url = url.as_str().to_string();
                let target = target_for_window.clone();
                tauri::async_runtime::spawn(async move {
                    submit_callback(&target, &login_state, &callback_url).await;
                });
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .build()
        .map_err(|error| format!("打开登录窗口失败: {error}"))?;

    // 关窗即视为放弃登录：通知后端中止轮询，并让等待循环退出
    let handle = app.clone();
    let state_for_close = login_state.to_string();
    let target_for_close = target.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { .. } = event {
            if login_is_current_for(&handle, &state_for_close, &target_for_close) {
                clear_active_login(&handle, &state_for_close);
                let payload = json!({ "state": state_for_close });
                let target = target_for_close.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = target.call("POST", "/api/session/login/cancel", Some(&payload)).await;
                });
            }
        }
    });

    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    let outcome = loop {
        if tokio::time::Instant::now() >= deadline {
            break Err("网页登录等待超时（5 分钟），请重试".to_string());
        }
        tokio::time::sleep(POLL_INTERVAL).await;

        // 窗口被关掉（或已取消）：结束等待
        if app.get_webview_window(&window_label).is_none() || !login_is_current_for(app, login_state, target) {
            break Ok(json!({ "ok": false, "canceled": true }));
        }
        // KukuAI（主站登录方案，见 `providers/kuku/login.rs` 的模块头）：
        // 用户在内嵌窗口的 `kuku.baidu.com` 里正常登录，壳侧以 **Cookie 存储
        // 里出现 BDUSS** 作为成功判据（读 cookie 走独立线程 + 超时，见
        // `read_window_cookies`；Windows 上同步调 cookies() 会死锁）。
        // 触发时机：导航事件（登录必然经过导航：跳 passport、回跳主站）
        // 之后立即读一次；另有每 4 拍（8 秒）兜底，防止「登录后长时间
        // 不导航」漏掉。首次发现 BDUSS 后再等 4 秒交回（等影子 cookie
        // BDUSS_BFESS 刷新完，见上面 `kuku_bduss_seen_at` 的说明）。
        //
        // 交回后的「会话激活」（换发 genflowpro 作用域 STOKEN）在后端做
        // （`providers/kuku/engine.rs`）—— 那一步要调官方客户端引擎算签名，
        // 浏览器页面里做不了，壳侧不再做任何等待门。
        if provider == "kuku" {
            kuku_check_tick += 1;
            let nav_count = nav_counter_for_check.load(Ordering::SeqCst);
            let navigated = nav_count != kuku_last_nav;
            if navigated {
                kuku_last_nav = nav_count;
            }
            let quick_url_hit = window
                .url()
                .map(|current| current.to_string().contains("/passApi/html/success.html"))
                .unwrap_or(false);
            let mut should_submit = quick_url_hit;
            if !kuku_submitted.load(Ordering::SeqCst)
                && (navigated || kuku_bduss_seen_at.is_some() || kuku_check_tick % 4 == 0)
            {
                match read_window_cookies(&window).await {
                    Ok(cookies) => {
                        let (header, has_bduss) = kuku_cookie_header(&cookies);
                        eprintln!(
                            "[login] KukuAI Cookie 检测：共 {} 条，BDUSS {}（头长 {}）",
                            cookies.len(),
                            if has_bduss { "已出现" } else { "未出现" },
                            header.len()
                        );
                        if has_bduss {
                            let is_first = kuku_bduss_seen_at.is_none();
                            let first_seen = *kuku_bduss_seen_at
                                .get_or_insert_with(tokio::time::Instant::now);
                            if is_first {
                                kuku_log_bduss_candidates(&cookies);
                            }
                            let stable = first_seen.elapsed() >= Duration::from_secs(4);
                            if stable {
                                // 用**刚读到的最新** cookie 交回（等稳定期间
                                // 影子 cookie 可能已刷新）
                                should_submit = true;
                            } else {
                                eprintln!(
                                    "[login] KukuAI 已发现 BDUSS，等 4 秒让会话稳定后再交回…"
                                );
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("[login] KukuAI 读取窗口 Cookie 失败（下轮重试）: {error}");
                    }
                }
            }
            if should_submit && !kuku_submitted.load(Ordering::SeqCst) {
                let blocked = kuku_retry_block_until
                    .map(|until| tokio::time::Instant::now() < until)
                    .unwrap_or(false);
                if blocked {
                    eprintln!("[login] KukuAI 交回退避中（30 秒），等下一轮再试");
                } else {
                    kuku_submitted.store(true, Ordering::SeqCst);
                    if let Err(error) = submit_kuku_login(&window, login_state).await {
                        eprintln!("[login] 交回 KukuAI 登录态失败（下轮重试）: {error}");
                        kuku_submitted.store(false, Ordering::SeqCst);
                        kuku_retry_block_until = Some(
                            tokio::time::Instant::now() + Duration::from_secs(30),
                        );
                    } else {
                        kuku_bduss_seen_at = None;
                    }
                }
            }
        }
        // OrcaTerm（官方桌面端 OAuth 链，见 `providers/orcaterm/login.rs` 的
        // 模块头）：**不需要这里做任何检测** —— 回调
        // （`orcaterm://oauth_callback?session_id=…`）由 `on_navigation` /
        // `on_new_window` 拦下并交给后端换令牌，成功与否统一走 `/wait`。
        // 初版那套「读窗口 cookie 找 ot_session」已删除：那条 Cookie 在
        // SPA 内扫码登录时根本不会被写出（见模块头的实测对照）。
        if provider == "deepseek-web" && !deepseek_submitted {
            match crate::deepseek_login::credentials(&window, &mut deepseek_capture).await {
                Ok(Some(credentials)) if login_is_current_for(app, login_state, target) => {
                    deepseek_submitted = true;
                    submit_callback(target, login_state, &credentials).await;
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("[login] {error}");
                }
            }
        }
        if let Some(region) = monkeycode_region.filter(|_| !monkeycode_submitted) {
            match crate::monkeycode_login::credentials(&window, region).await {
                Ok(Some(credentials)) if login_is_current_for(app, login_state, target) => {
                    monkeycode_submitted = true;
                    submit_callback(target, login_state, &credentials).await;
                }
                Ok(_) => {}
                Err(error) => eprintln!("[login] {error}"),
            }
        }
        if provider == "doubaowork" && !doubaowork_submitted {
            match crate::doubaowork_login::cookie(&window).await {
                Ok(Some(cookie)) if login_is_current_for(app, login_state, target) => {
                    doubaowork_submitted = true;
                    submit_callback(target, login_state, &cookie).await;
                }
                Ok(_) => {}
                Err(error) => eprintln!("[login] 豆包工作 Cookie 读取失败：{error}"),
            }
        }
        match poll_once(target, login_state).await {
            PollOutcome::Pending(_) => continue,
            // 任务载荷（`{account, warning…}`）随成功结果透传：前端据此
            // 在「账号已添加」之后补一条警告（例如 KukuAI 的凭证未通过
            // 上游复核 —— 账号未开通 KukuAI 时就是这条路）。
            PollOutcome::Done(payload) => break Ok(json!({ "ok": true, "payload": payload })),
            // 任务已落定失败（state 校验失败 / 授权码已失效 / 换取凭证失败）：
            // 立刻透出真实文案。继续轮询只会把它盖成 5 分钟后的「等待超时」，
            // 用户看不到任何可行动的原因。
            PollOutcome::Failed(error, _) => break Err(error),
            PollOutcome::Unreachable(error) => {
                // 任务已被后端清理（用户取消 / 过期）→ 与关窗同一种结局
                if task_gone(&error) {
                    break Ok(json!({ "ok": false, "canceled": true }));
                }
                eprintln!("[login] 读取登录进度失败（继续等待）: {error}");
                continue;
            }
        }
    };

    let _ = window.destroy();
    drop(window);
    drop(profile);
    outcome
}

/// 把窗口捕获到的回调 URL 交给后端换凭证。
///
/// 失败只打日志：真正的错误文案由后端写进登录任务，随下一次 `/wait` 返回，
/// 前端与等待循环都从那里读（同一个出口，不必在这里造第二份文案）。
/// 等待循环每 2 秒看一次 `/wait`，回调整体是一次本地 HTTP 调用（毫秒级），
/// 因此不需要额外唤醒机制。
pub(super) async fn submit_callback(target: &LoginTarget, login_state: &str, callback_url: &str) {
    let payload = json!({ "state": login_state, "callbackUrl": callback_url });
    match target.call("POST", "/api/session/login/callback", Some(&payload)).await {
        Ok(_) => eprintln!("[login] 已捕获登录回调并提交给网关"),
        Err(_) => eprintln!("[login] 提交登录回调失败，请查看登录进度提示"),
    }
}

/// 读登录窗口的 WebView2 Cookie 存储（含 HttpOnly）。
///
/// ── 为什么必须独立线程 + 超时 ────────────────────────────────
/// Windows 上 `cookies()` 内部要等 WebView2 异步完成回调：在主线程/同步
/// 命令里直接调会与消息循环互相等待而**死锁**（tauri 文档的 Known issues，
/// 现象正是「窗口停住、永不收尾」）。这里挪到 `spawn_blocking` 独立线程，
/// 再包一层 3 秒超时兜底 —— 读不到就当失败，绝不卡死调用方。
pub(crate) async fn read_window_cookies(
    window: &tauri::WebviewWindow,
) -> Result<Vec<tauri::webview::Cookie<'static>>, String> {
    let window_owned = window.clone();
    // 闭包返回类型显式标注：`cookies()` 的返回形态一旦与预期不符，
    // 这里的标注会让编译器直接指出真实类型（而不是在后面 match 处
    // 绕出一串难以定位的推断错误）。
    let handle = tokio::task::spawn_blocking(
        move || -> Result<Vec<tauri::webview::Cookie<'static>>, tauri::Error> {
            window_owned.cookies()
        },
    );
    let nested = tokio::time::timeout(Duration::from_secs(10), handle).await;
    // 三层 Result 逐层展开：Elapsed（超时）→ JoinError（任务失败）→
    // tauri::Error（cookies() 本身），最后拿到 Vec<Cookie>。
    let inner = match nested {
        Ok(result) => result,
        Err(_) => return Err("读取登录窗口 Cookie 超时（WebView2 未响应）".to_string()),
    };
    let joined = match inner {
        Ok(result) => result,
        Err(error) => return Err(format!("读取登录窗口 Cookie 的后台任务失败: {error}")),
    };
    match joined {
        Ok(list) => Ok(list),
        Err(error) => Err(format!("读取登录窗口 Cookie 失败: {error}")),
    }
}

/// 用系统默认浏览器打开链接。
///
/// 公开给 commands.rs 复用（打开 Release 页面）：它原来的实现是同一份
/// `cmd /C start`，有下面这个同样的 `&` 截断缺陷 —— 更新说明链接虽然大多
/// 不含查询串，但没有理由留着两份行为不一致的实现。
///
/// ── 为什么不用 `cmd /C start`（曾经的实现，两个真实故障的来源）──
/// 登录 URL 形如 `https://.../login?platform=workbuddy&state=<uuid>`，
/// 而 `cmd` 把 `&` 当**命令分隔符**：实际执行变成
///   ① `start "" https://.../login?platform=workbuddy`
///   ② `state=<uuid>`（一条不存在的命令）
/// 后果有两个，且都很难从现象反推：
///   1. 浏览器打开的登录页**没有 state** —— 用户能正常登录，但上游无法把
///      这次登录与本地发起的任务绑定，后端轮询 `auth/token` 永远返回
///      11217（登录中），前端一直卡在「等待登录完成」直到 5 分钟超时；
///   2. ② 那条命令让 cmd 报错，黑窗口一闪而过。
///
/// 因此改用 `ShellExecuteW`：直接交给 shell 打开 URL，不经过命令解释器，
/// 既不解析 `&`，也不创建控制台窗口。`SW_SHOWNORMAL` 让浏览器正常前台打开。
#[cfg(windows)]
pub fn open_in_browser(url: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    const SW_SHOWNORMAL: i32 = 1;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut std::ffi::c_void;
    }

    let to_wide = |text: &str| -> Vec<u16> {
        std::ffi::OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
    };
    let operation = to_wide("open");
    let file = to_wide(url);

    // ShellExecuteW 的返回值 <= 32 表示失败（这是 Win32 的历史约定）
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(format!("打开系统浏览器失败（ShellExecute 返回 {result:?}）"));
    }
    Ok(())
}

/// 非 Windows 平台的等价实现（本项目的打包目标只有 Windows，
/// 保留分支是为了 `cargo check` 在其它平台也能过）
#[cfg(not(windows))]
pub fn open_in_browser(url: &str) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // URL 作为独立 argv 传入，不经过 shell，`&` 不会被解释
    std::process::Command::new(opener)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("打开系统浏览器失败: {error}"))
}
