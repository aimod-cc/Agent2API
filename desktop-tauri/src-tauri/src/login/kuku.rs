//! KukuAI（百度）短信登录自动化与 Cookie 捕获提交。

use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use super::{
    clear_active_login, current_login, emit_login_state, login_window_label, poll_once,
    read_window_cookies, run_embedded, start_provider_login, task_gone, LoginState, LoginTarget,
    PollOutcome, LOGIN_TIMEOUT, POLL_INTERVAL,
};
use crate::gateway;
use crate::state::ActiveLogin;

/// KukuAI 短信自动流程脚本：自动填手机号、点发码、等验证码、自动填码登录。
///
/// ── 登录态交回不由脚本做 ─────────────────────────────────────
/// passport 登录成功后跳转 `success.html`，`BDUSS` 是 **HttpOnly** Cookie，
/// `document.cookie` 读不到 —— 交回由壳侧在 `run_embedded` 的等待循环里
/// 检测 `success.html` 跳转后读 WebView2 的 Cookie 存储完成
/// （`cookies()` 含 HttpOnly，见 [`submit_kuku_login`]）。脚本只负责
/// 「替用户点」：手机号由 `start_kuku_sms` 带进来，验证码由
/// `submit_kuku_sms_code` 经 `window.eval("window.__kukuSmsCode='…'")`
/// 写入页面变量（脚本轮询到就填）。
///
/// ── 图形验证码天然兼容 ─────────────────────────────────────
/// passport 对异常 IP / 高频可能要求图形验证码（页面上多一个输入框）。脚本
/// 检测到验证码输入框可见就经 `document.title` 上报（壳的监视任务据此把
/// 隐藏窗口亮出来），用户填完图形验证码后短信正常发出，脚本继续自动走。
///
/// ── React 受控输入 ─────────────────────────────────────────
/// passport 表单是 React 受控组件，直接 `el.value = x` 不会进 React 状态，
/// 必须走原生 value setter + `input` 事件（页面结构用的是 `TANGRAM__PSP_4`
/// 前缀，实测 `loginMerge.html` 与通用 passport 弹窗同一套 DOM，
/// 见 asar 对读与 2026-10-07 浏览器实测）。
pub(super) fn kuku_sms_script(phone: &str) -> String {
    format!(
        r#"
(function () {{
  // ── 防重复注入 ──────────────────────────────────────────────
  // 壳侧会**周期性重新注入**本脚本（initialization_script 的注入时机在
  // WebView2 首次导航时可能早于 location 就绪，只靠它脚本有没跑起来的
  // 风险；周期性 eval 兜底）。同一 document 内重复执行由这个 flag 拦住；
  // 页面导航后 window 重置，flag 自然清零、脚本重新初始化。
  if (window.__kukuInjected) return;
  window.__kukuInjected = true;
  var PHONE = '{phone}';
  // ── 宽容选择器（不写死 TANGRAM__PSP_4 前缀）──────────────────
  // 组件实例编号随页面版本浮动（PSP_4 只是 loginMerge.html 当前值），只有
  // `__smsPhone` 这类**后缀**是模板层稳定的。实测（2026-10-07）手机号框
  // name 是 username、动态密码框 name 是 password，与账密表单重名 ——
  // 所以**不按 name 匹配**，一律走 id 后缀。
  function q(sel) {{ return document.querySelector(sel); }}
  function findAll(sel) {{ return Array.prototype.slice.call(document.querySelectorAll(sel)); }}
  function phoneInput() {{ return q('[id$="__smsPhone"]'); }}
  function codeInput() {{ return q('[id$="__smsVerifyCode"]'); }}
  function sendBtn() {{
    return findAll('button, a').find(function (n) {{
      return /发送动态密码|获取验证码/.test(n.textContent || '');
    }});
  }}
  function submitBtn() {{ return q('[id$="__smsSubmit"]'); }}
  // ── 状态上报（壳侧监视任务读 document.title 判定，见 start_kuku_sms）──
  // eval 拿不到页面变量（fire-and-forget），title 是壳能同步读的通道。
  // 中间态（READY/FILLED/CLICKED）让监视任务与前端能看出脚本走没走。
  var T_READY = 'WB_KUKU_READY';          // 脚本已启动（页面加载完成）
  var T_FILLED = 'WB_KUKU_PHONE_FILLED';  // 手机号已填入
  var T_CLICKED = 'WB_KUKU_SEND_CLICKED'; // 已点「发送动态密码」
  var T_SENT = 'WB_KUKU_SMS_SENT';        // 短信已发出：保持隐藏等用户填码
  var T_CAPTCHA = 'WB_KUKU_NEED_CAPTCHA'; // 需要图形验证码：亮窗让用户填
  var T_LOGIN_OK = 'WB_KUKU_LOGIN_OK';    // 登录成功（同页「提交成功」形态）
  function report(title) {{
    try {{ document.title = title; }} catch (e) {{}}
  }}
  function loginDone() {{
    // loginMerge.html 登录成功**不跳转**，停在本页显示「好开心，提交成功啦！」
    // （实测 2026-10-07）。壳侧据此触发交回（BDUSS 由壳读 Cookie 存储）。
    var body = (document.body && document.body.innerText) || '';
    return /提交成功|登录成功/.test(body);
  }}
  function sendDone() {{
    // 发码成功的标志：发送按钮进入冷却倒计时（文本变成「重新发送(48)」
    // 或含数字+s 的倒计时，且 disabled）。注意**不能**再用「发送动态密码」
    // 匹配 —— 发码后按钮文本就变了，用旧正则永远认不出（真实 bug）。
    var b = findAll('button').find(function (n) {{
      return n.disabled && /重新发送|\d+\s*s/.test(n.textContent || '');
    }});
    return Boolean(b);
  }}
  function captchaBoxVisible() {{
    // 图形验证码输入框（passport 风控弹窗里的 verifyCode）。
    // 用户名登录表单也常驻一个 verifyCode 框 —— 但短信流程点发码后
    // 若按钮已进入倒计时（短信已发），那个框与短信无关，见下方顺序。
    var boxes = findAll('input[id*="verifyCode"], input[id*="vcode"]');
    var v = boxes.find(function (n) {{
      var style = window.getComputedStyle(n);
      return style.display !== 'none' && style.visibility !== 'hidden';
    }});
    return Boolean(v);
  }}
  var timer = setInterval(function () {{
    try {{
      // 还没导航到百度域（脚本可能先注入在 about:blank）：等下一轮。
      // 检查放在轮询里而不是脚本顶层 —— 顶层检查会把「注入早于 location
      // 就绪」的这一次执行整个吃掉（真实踩过：脚本静默不工作）。
      if (location.hostname.indexOf('baidu.com') === -1) return;
      // 0. 状态上报（每轮都写，页面不会自己改 title）。顺序重要：
      //    登录成功（页面出现「提交成功」）最优先 —— 此时发送按钮倒计时
      //    可能还在，不能让它盖掉登录成功信号；短信已发（倒计时）次之
      //    （此时即使页面有可见验证码框也**不是**拦截，实测 2026-10-07）。
      if (loginDone()) {{
        report(T_LOGIN_OK);
      }} else if (sendDone() || window.__kukuSentOk) {{
        window.__kukuSentOk = true;
        report(T_SENT);
      }} else if (captchaBoxVisible()) {{
        report(T_CAPTCHA);
      }} else if (!window.__kukuReady) {{
        window.__kukuReady = true;
        report(T_READY);
      }}
      // 1. 切到「短信快捷登录」tab（点一次即可；tab 不存在说明页面已是短信形态）
      if (!window.__kukuTab) {{
        var tab = q('a.pass-sms-btn') || findAll('a, span, div').find(function (n) {{
          return /短信快捷登录|短信登录/.test(n.textContent || '');
        }});
        if (tab) {{ window.__kukuTab = true; tab.click(); }}
      }}
      // 2. 填手机号 + 点「发送动态密码」
      var phone = phoneInput();
      if (phone && !window.__kukuSent) {{
        window.__kukuSent = true;
        report(T_FILLED);
        var setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
        setter.call(phone, PHONE);
        phone.dispatchEvent(new Event('input', {{ bubbles: true }}));
        setTimeout(function () {{
          var b = sendBtn();
          if (b) {{
            report(T_CLICKED);
            b.click();
          }}
        }}, 400);
      }}
      // 3. 填验证码 + 点「登录并添加」所在的提交按钮
      var code = codeInput();
      if (code && window.__kukuSmsCode) {{
        // 填码只做一次（页面不清空就不用重填）；点提交按节流重试 ——
        // passport 的提交按钮填码瞬间可能还 disabled（风控校验没走完），
        // 一次性 flag 会永远错过那次点击。
        if (!window.__kukuCodeFilled) {{
          window.__kukuCodeFilled = true;
          var setter2 = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
          setter2.call(code, window.__kukuSmsCode);
          code.dispatchEvent(new Event('input', {{ bubbles: true }}));
        }}
        var sub = submitBtn();
        if (sub && !sub.disabled && !window.__kukuSubmitting) {{
          window.__kukuSubmitting = true;
          sub.click();
          // 若点击无效（按钮校验后恢复），8 秒后允许再试一次
          setTimeout(function () {{ window.__kukuSubmitting = false; }}, 8000);
        }}
      }}
      // 不做次数上限：脚本随窗口存活，登录完成（壳读到 Cookie 后任务 Done）
      // 或窗口销毁才停 —— 用户拖很久才填码 / 手动补图形验证码时仍然要活着。
    }} catch (e) {{}}
  }}, 500);
}})();
"#,
        phone = phone,
    )
}

/// KukuAI 短信自动流程的发起：打开登录窗口（注入自动脚本）后**立即返回**，
/// 窗口在后台轮询 —— 验证码由 [`submit_kuku_sms_code`] 在用户收码后写入。
///
/// ── 为什么不在这里等完成 ────────────────────────────────────
/// 短信登录是「发码 → 收码 → 输码」两步交互，发码后窗口必须继续等用户输码；
/// 发起命令一等到完成，前端就永远等不到 verify 那一步了。因此这里
/// **spawn 后台等待循环**（复用 `run_embedded`：等 `/wait` Done / 失败 / 超时
/// 后自行关窗），命令本身立刻返回。
pub async fn start_kuku_sms(app: &AppHandle, phone: &str, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    if current_login(app).is_some() {
        return Err("已有登录流程在进行，请先完成当前登录或等待超时".to_string());
    }
    let started = start_provider_login("kuku", proxy).await?;
    let login_state = started
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录状态")?
        .to_string();
    let auth_url = started
        .get("authUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or("后端未返回登录链接，请检查网络")?
        .to_string();

    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: "sms".into(),
            provider: "kuku".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some("sms".into()),
            edition: None,
            provider: Some("kuku".to_string()),
        },
    );

    // 后台并行两条：
    //   1. run_embedded —— 窗口全程隐藏，脚本自动发码 / 等码 / 登录，
    //      完成后（Done / 失败 / 超时）自己关窗并清状态；
    //   2. 窗口监视 —— 只负责「需要人工介入时亮窗」：
    //      - 脚本上报「需要图形验证码」（页面出现验证码输入框）→ 立即亮窗，
    //        用户填完图形验证码后短信发出，脚本继续自动走；
    //      - 90 秒没等到发码确认（页面加载慢 / 结构变化等）→ 兜底亮窗，
    //        让用户直接在那个窗口里手动完成登录（脚本仍会交回 BDUSS）。
    //   失败只记日志：真正的文案在后端任务里，`submit_kuku_sms_code` 轮询
    //   `/wait` 时会读到并透给前端。
    let app_for_task = app.clone();
    let login_state_for_task = login_state.clone();
    let phone_for_task = phone.to_string();
    let monitor_label = login_window_label(&login_state_for_task);
    tauri::async_runtime::spawn(async move {
        let monitor = async {
            // 每 1 秒读一次窗口标题（脚本经 document.title 上报状态）。
            // 三级兜底，不让用户干等：
            //   - 10 秒内窗口没有任何脚本状态 → 页面没加载 / 脚本没启动，
            //     立即亮窗（用户能看到真实页面）；
            //   - 20 秒内没确认发码成功 → 发码可能被风控拦，亮窗；
            //   - 30 秒最终兜底亮窗。
            // 每次状态变化：壳日志 + `login:kuku-status` 事件推给前端
            // （面板提示行实时显示进度，用户不再「点了没反应」）。
            let mut last_seen = String::new();
            let emit_status = |status: &str| {
                let _ = app_for_task.emit("login:kuku-status", json!({ "status": status }));
            };
            let mut saw_script = false;
            for tick in 0..30 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(window) = app_for_task.get_webview_window(&monitor_label) else {
                    return; // 窗口已销毁（登录完成/取消），无事可监
                };
                let title = window.title().unwrap_or_default();
                if title != last_seen {
                    eprintln!("[login] KukuAI 短信窗口状态: {title}");
                    last_seen = title.clone();
                    match title.as_str() {
                        "WB_KUKU_SMS_SENT" => {
                            emit_status("sent");
                            return; // 短信已发出：保持隐藏，等用户填码
                        }
                        "WB_KUKU_NEED_CAPTCHA" => {
                            emit_status("captcha");
                            let _ = window.show();
                            return;
                        }
                        "WB_KUKU_READY" => {
                            saw_script = true;
                            emit_status("opening");
                        }
                        "WB_KUKU_PHONE_FILLED" => {
                            saw_script = true;
                            emit_status("filling");
                        }
                        "WB_KUKU_SEND_CLICKED" => {
                            saw_script = true;
                            emit_status("sending");
                        }
                        _ => {}
                    }
                }
                // 10 秒内脚本没有任何动静：页面没加载 / 脚本没注入 → 亮窗
                if tick == 10 && !saw_script {
                    eprintln!("[login] KukuAI 短信窗口 10 秒无脚本状态，亮窗让用户手动完成");
                    emit_status("timeout");
                    let _ = window.show();
                    return;
                }
            }
            // 30 秒未确认发码：亮窗兜底（用户可手动完成，登录态仍由壳读回）
            if let Some(window) = app_for_task.get_webview_window(&monitor_label) {
                eprintln!("[login] KukuAI 短信发码 30 秒未确认，亮窗让用户手动完成");
                emit_status("timeout");
                let _ = window.show();
            }
        };
        let run = run_embedded(
            &app_for_task,
            &LoginTarget::Local,
            "kuku",
            &auth_url,
            "登录 KukuAI 账号",
            &login_state_for_task,
            false,
            Some(&phone_for_task),
            true, // start_hidden：窗口隐藏，全程脚本后台操作
        );
        let (result, ()) = tokio::join!(run, monitor);
        if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
            let _ = gateway::call(
                "POST",
                "/api/session/login/cancel",
                Some(&json!({ "state": login_state_for_task.clone() })),
            )
            .await;
        }
        clear_active_login(&app_for_task, &login_state_for_task);
        if let Err(error) = result {
            eprintln!("[login] KukuAI 短信登录后台流程结束: {error}");
        }
    });

    Ok(json!({ "state": login_state }))
}

/// KukuAI 短信自动流程的收码：把用户收到的验证码写入登录窗口，等登录完成。
///
/// 写入方式：`window.eval("window.__kukuSmsCode='…'")` —— 窗口脚本每 500ms
/// 轮询这个变量，读到就自动填码点登录（见 [`kuku_sms_script`] 第 3 步）。
///
/// 然后轮询 `/wait` 直到后端任务 Done（登录完成、账号已落）或失败 / 超时；
/// 完成后调 `/api/accounts` 取该账号返回 `{account, list}`（与
/// `POST /api/accounts` 的响应同形状，前端直接交给「已添加账号」收尾逻辑）。
pub async fn submit_kuku_sms_code(
    app: &AppHandle,
    code: &str,
) -> Result<serde_json::Value, String> {
    let active = current_login(app).ok_or("没有进行中的 KukuAI 短信登录，请先点「获取验证码」")?;
    if active.provider != "kuku" || active.mode != "sms" {
        return Err("没有进行中的 KukuAI 短信登录，请先点「获取验证码」".to_string());
    }
    let window_label = login_window_label(&active.state);
    let Some(window) = app.get_webview_window(&window_label) else {
        return Err("KukuAI 登录窗口已关闭，请重新发起短信登录".to_string());
    };
    let code = code.trim().to_string();
    if code.len() != 6 || !code.chars().all(|ch| ch.is_ascii_digit()) {
        return Err("请填写 6 位数字验证码".to_string());
    }
    // 等登录完成（与 run_embedded 的等待循环同一出口：/wait 三态）
    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err("等待登录完成超时，请重试".to_string());
        }
        // 每轮重写验证码变量（fire-and-forget）：passport 页面可能在发码后
        // 刷新（图形验证码 / 风控重渲染），一次性写入会随旧页面一起丢 ——
        // 窗口脚本每 500ms 轮询这个变量，新页面里读到就自动填码提交。
        let _ = window.eval(&format!("window.__kukuSmsCode = '{}';", code));
        tokio::time::sleep(POLL_INTERVAL).await;
        match poll_once(&LoginTarget::Local, &active.state).await {
            PollOutcome::Pending(_) => continue,
            PollOutcome::Done(_) => break,
            PollOutcome::Failed(error, _) => return Err(error),
            PollOutcome::Unreachable(error) => {
                if task_gone(&error) {
                    return Err("登录已被取消或过期，请重新发起".to_string());
                }
                eprintln!("[login] 读取登录进度失败（继续等待）: {error}");
                continue;
            }
        }
    }
    // 完成：取账号列表，挑本次落的 KukuAI 账号返回（与添加账号响应同形状）
    let accounts = gateway::call("GET", "/api/accounts", None)
        .await
        .map_err(|error| format!("登录完成，但读取账号列表失败：{error}"))?;
    let list = accounts
        .get("list")
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    let account = list
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .filter(|item| item.get("provider").and_then(serde_json::Value::as_str) == Some("kuku"))
                .max_by_key(|item| item.get("addedAt").and_then(serde_json::Value::as_i64).unwrap_or(0))
                .cloned()
        })
        .unwrap_or_else(|| serde_json::json!({ "provider": "kuku", "name": "KukuAI 账号" }));
    Ok(json!({ "account": account, "list": list }))
}

/// 库库登录窗口只访问官方百度域站点，不由插件 JSON 扩大捕获来源。
pub(super) fn kuku_login_url(url: &url::Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| {
            let domain = host.trim_end_matches('.').to_ascii_lowercase();
            domain == "baidu.com" || domain.ends_with(".baidu.com")
        })
}

pub(super) fn kuku_cookie_rank(name: &str, domain: &str) -> u8 {
    match name {
        "PTOKEN" | "PTOKEN_BFESS" | "PASS_STOKEN" => match domain {
            "passport.baidu.com" => 5,
            "wappass.baidu.com" => 4,
            "baidu.com" => 3,
            "kuku.baidu.com" => 2,
            _ => 1,
        },
        "BDUSS" | "BDUSS_BFESS" => match domain {
            "baidu.com" => 5,
            "kuku.baidu.com" => 4,
            "passport.baidu.com" => 3,
            "wappass.baidu.com" => 2,
            _ => 1,
        },
        _ => match domain {
            "kuku.baidu.com" => 5,
            "baidu.com" => 4,
            "passport.baidu.com" => 3,
            "wappass.baidu.com" => 2,
            _ => 1,
        },
    }
}

/// 仅投影本次官方窗口中协议需要的百度 Cookie，含 HttpOnly；同名项按百度子域优先级择一保留。
pub(super) fn kuku_cookie_snapshot(
    cookies: &[tauri::webview::Cookie<'static>],
) -> (String, Option<(String, String)>) {
    const ALLOWED: &[&str] = &["BDUSS", "BDUSS_BFESS", "STOKEN", "PTOKEN", "PTOKEN_BFESS",
        "BAIDUID", "BAIDUID_BFESS", "PANPSC", "BIDUPSID", "PSTM", "PASS_STOKEN"];
    struct Candidate<'a> {
        name: &'static str,
        value: &'a str,
        rank: u8,
        expires: i64,
    }
    if cookies.len() > 2048 { return (String::new(), None); }
    let now = chrono::Utc::now().timestamp();
    let mut values: Vec<Candidate<'_>> = Vec::new();
    for cookie in cookies {
        let domain = cookie.domain().unwrap_or("")
            .trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
        if domain != "baidu.com" && !domain.ends_with(".baidu.com") { continue; }
        let Some(name) = ALLOWED.iter().copied().find(|name| cookie.name().eq_ignore_ascii_case(name)) else { continue; };
        if cookie.path().is_some_and(|path| !matches!(path, "/" | "")) { continue; }
        let value = cookie.value();
        let expires = cookie.expires_datetime().map(|dt| dt.unix_timestamp());
        if value.is_empty() || expires.is_some_and(|timestamp| timestamp <= now) { continue; }
        if value.len() > 8192 || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte) && byte != b';') {
            continue;
        }
        let rank = kuku_cookie_rank(name, &domain);
        let expires_key = expires.unwrap_or(0);
        if let Some(existing) = values.iter_mut().find(|entry| entry.name == name) {
            if (rank, expires_key) > (existing.rank, existing.expires) {
                *existing = Candidate { name, value, rank, expires: expires_key };
            }
        } else {
            values.push(Candidate { name, value, rank, expires: expires_key });
        }
    }
    values.sort_unstable_by_key(|entry| entry.name);
    let bduss = values.iter().find(|entry| entry.name == "BDUSS" && entry.value.len() >= 8)
        .map(|entry| entry.value);
    let bduss_bfess = values.iter().find(|entry| entry.name == "BDUSS_BFESS" && entry.value.len() >= 8)
        .map(|entry| entry.value);
    let bduss_key = (bduss.is_some() || bduss_bfess.is_some()).then(|| {
        (bduss.unwrap_or_default().to_string(), bduss_bfess.unwrap_or_default().to_string())
    });
    let header = values.iter().map(|entry| format!("{}={}", entry.name, entry.value))
        .collect::<Vec<_>>().join("; ");
    if header.len() > 64 * 1024 { (String::new(), None) } else { (header, bduss_key) }
}

pub(super) fn kuku_cookie_header(cookies: &[tauri::webview::Cookie<'static>]) -> (String, bool) {
    let (header, bduss_key) = kuku_cookie_snapshot(cookies);
    (header, bduss_key.is_some())
}

/// 诊断只记候选域、路径和长度，不输出 Cookie 或 BDUSS 的任何片段。
pub(super) fn kuku_log_bduss_candidates(cookies: &[tauri::webview::Cookie<'static>]) {
    for cookie in cookies {
        if cookie.name().eq_ignore_ascii_case("BDUSS") {
            eprintln!(
                "[login] KukuAI BDUSS 候选：domain={:?} path={:?} 长度={}",
                cookie.domain().unwrap_or(""), cookie.path().unwrap_or(""), cookie.value().len()
            );
        }
    }
}

/// KukuAI 登录态交回：用户在主站窗口里登录成功后，读 WebView2 的 Cookie
/// 存储（含 HttpOnly —— 页面脚本 `document.cookie` 读不到 BDUSS），把完整
/// 百度域会话拼成 Cookie 头 POST 网关收尾（见 `read_window_cookies` 的说明）。
pub(super) async fn submit_kuku_login(
    window: &tauri::WebviewWindow,
    login_state: &str,
) -> Result<(), String> {
    let cookies = read_window_cookies(window).await?;
    let (cookie_header, has_bduss) = kuku_cookie_header(&cookies);
    if !has_bduss {
        return Err("登录窗口没有 BDUSS（登录态尚未写入），请稍后重试".to_string());
    }
    let payload = json!({ "state": login_state, "cookie": cookie_header });
    gateway::call("POST", "/api/session/login/kuku/complete", Some(&payload))
        .await
        .map_err(|error| format!("网关收尾失败: {error}"))?;
    Ok(())
}
