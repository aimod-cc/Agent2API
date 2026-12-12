//! 登录流程：拉起登录窗口（内嵌 WebView 或系统浏览器）并轮询后端直到完成。
//!
//! 后端把登录拆成三步：start 拿 state+authUrl → 用户在页面上完成 →
//! 轮询 wait 拿结果。桌面端只负责托管页面与轮询，不接触任何凭证。
//!
//! ── 三家 provider 的三条链（为什么这里要分流）────────────────
//!   - **workbuddy**：后端向自己上游要 state/authUrl，凭证由后端轮询上游拿回，
//!     桌面端**完全没有回调要处理**。系统浏览器模式（external）也能用，
//!     因为用户在哪登录都行 —— 判定归后端。
//!   - **小浣熊**：官方登录页在登录成功后跳转自定义协议
//!     `office-raccoon://auth/callback?code=…&state=…`，那个 code 必须由网关
//!     换成凭证（code 是给服务端的，不是给用户的）。**难点在于谁能拿到那个 URL**：
//!     Electron 版能在会话里 `session.protocol.handle('office-raccoon', …)` 接管
//!     自定义协议，Tauri 没有这个能力（Tauri 的 custom-protocol 是给自己 webview
//!     加载前端资源用的，不是系统级 URL scheme 注册），WebView2 的
//!     NavigationStarting 也只在**导航发生前**问一句要不要拦。因此这里改成：
//!     在导航拦截里认出回调 URL → **拦下导航** → 把 URL 原样 POST 给后端
//!     （`/api/session/login/callback`），由此完成「窗口自己捕获回调」。
//!     也正因如此，小浣熊**只提供内嵌窗口**：系统浏览器模式下那个深链要靠
//!     系统注册 `office-raccoon://` 才回得来（那是官方客户端注册的，装了才有），
//!     给用户一个「大概率永远收不到回调」的选项只会制造难查的卡死。
//!   - **Qoder**：设备授权（PKCE）——授权页只负责把设备码交给用户点的那个账号，
//!     凭证由网关轮询设备令牌接口取回（`providers::qoder::oauth`），桌面端同样
//!     没有回调。内嵌与系统浏览器两种方式都可选（前者用全新的临时数据目录，
//!     所以能连着添加多个互不影响的账号）。
//!   - **CatPaw**：上游把 `{token, state}` 表单 **POST 到本机网关**的 loopback
//!     端口，壳侧同样没有回调要处理（见 `core::login::catpaw`）。
//!   - **AutoClaw 国际版（OAuth）**：与 CatPaw 同一形态（回调落在本机网关的
//!     loopback 端口），但**发起顺序是倒的** —— 授权地址由**前端**拿好再交给壳
//!     （它前面有一次必须在浏览器里跑完的强制风控验证码，见
//!     [`start_autoclaw_oauth`] 的说明），所以它不走 `start()` 那条
//!     「壳问后端要 authUrl」的路，而是由 `start_autoclaw_oauth_login` 这条
//!     命令直接接收 `{state, authUrl}`。
//!
//! ── 凭什么三个 provider 共用同一段轮询 ────────────────────
//! 三家的差别只有「授权地址怎么来」与「谁算登录成功」，两者都被后端收进了
//! `LoginTask`：壳只做「打开 URL → 每 2 秒问一次 `/wait` → 按结果收尾」。
//! 唯一的壳侧差异是回调拦截（只有小浣熊需要），因此 workbuddy 与 Qoder 走同一条
//! 内嵌窗口路径；内嵌窗口本身对三家一视同仁地**每次新建临时数据目录**（见
//! `login_profile.rs`：这是「添加第二个账号时不复用上一个账号登录态」的关键）。
//!
//! ── User-Agent 为什么**不需要**清洗（与原 Electron 版的差别）─────
//! Electron 版的登录窗口带 `Electron/xx` 段，源实现特意把它抹掉（有些登录页会
//! 按 UA 拦非浏览器客户端）。Tauri/WebView2 这边没有这个问题：壳没有覆盖 UA
//! （`WebviewWindowBuilder::user_agent` 没被调用，wry 也不追加任何壳标识），
//! 于是登录窗口用的是 **WebView2 自己的标准 Edge UA**
//! （`Mozilla/5.0 … Chrome/… Edg/…`），本来就是一个普通浏览器的形态。
//! 主动去改它反而有两个代价：一是要自己拼一份 UA（版本号会过期），
//! 二是「UA 与 CH-UA 头不一致」在部分站点的风控里比「多一个 Electron 段」更显眼。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::gateway;
use crate::login_profile::LoginProfile;
use crate::state::ActiveLogin;

mod result;
mod managed_wait;
pub(crate) mod managed_window;
mod target;

pub(crate) use target::LoginTarget;

pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// WorkBuddy 国际版登录页「只留 OneID/邮箱」的强制样式 id。
///
/// 上游前端（`index-*.js`）在 `enable_oneid_only_login` 为 true 时，把这段样式
/// 注入登录 iframe 的 head，隐藏 `#kc-social-providers`（Google / GitHub / X
/// 三个按钮的容器）并强制切到邮箱 tab。开关来自：
///   GET https://www.workbuddy.ai/v2/plugin/login/entry-policy
///   → {"data":{"enable_oneid_only_login":true}}
/// 按钮本身与 Keycloak 的 broker 通道都是好的（实测 `broker/google/login`
/// 能正常跳 accounts.google.com），所以摘掉这段样式即可恢复入口。
const SOCIAL_HIDDEN_STYLE_ID: &str = "oneid-only-login-style";

/// 摘掉上面那段样式，恢复 Google / GitHub / X 入口。
///
/// ── 为什么用 `for_all_frames` 注入 ──────────────────────────
/// 登录页是**两层**结构：外层 `www.workbuddy.ai/login` 只是个壳，真正的
/// Keycloak 授权页在内层 iframe 里，样式也由外壳注进那个 iframe。注入脚本要
/// 在 iframe 的文档里生效，就必须用 `initialization_script_for_all_frames`
/// （wry 在 Windows 上走 `AddScriptToExecuteOnDocumentCreated`，覆盖所有 frame）。
///
/// ── 为什么是「反复摘」而不是「摘一次」 ────────────────────────
/// 注入不止一次：每次 iframe 重新加载（登录中途跳转回来、语言切换）外壳都会
/// 再插一遍，且注入方先判断「有没有这个 id」——所以我们必须**持续**盯着并移除，
/// 而不是只处理一次。用一个 setInterval 轮询是最省事且不依赖 DOM 事件顺序的做法：
/// 样式可能在 DOMContentLoaded 之前就进了 head，事件监听容易错过那一拍。
/// 间隔 200ms 只做一个 getElementById，开销可以忽略。
///
/// ── 边界 ──────────────────────────────────────────────────
///   1. 只在 `workbuddy.ai` 域名上动手：登录窗口会跳到 accounts.google.com /
///      github.com，那些页面不该被注入任何东西。
///   2. 只移除**那一个 id** 的 style，不碰别的节点，也不改 `switchTab` 行为 ——
///      用户的默认落点仍是上游决定的那个 tab，我们只是不再隐藏入口。
fn social_restore_script() -> String {
    // 样式 id 从常量注入，避免这里再写一份字面量（两处一旦不一致就是
    // 「脚本在跑但什么都没摘掉」这种没有任何报错的静默失效）。
    format!(
        r#"
(function () {{
  var STYLE_ID = '{style_id}';
  if (!/(^|\.)workbuddy\.ai$/.test(location.hostname)) return;
  function strip() {{
    var el = document.getElementById(STYLE_ID);
    if (el && el.parentNode) el.parentNode.removeChild(el);
  }}
  strip();
  setInterval(strip, 200);
}})();
"#,
        style_id = SOCIAL_HIDDEN_STYLE_ID,
    )
}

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
fn kuku_sms_script(phone: &str) -> String {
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

/// workbuddy 登录窗口允许导航的域名，取自两版 cli/product.json 的
/// internalDomain / externalDomain / iOADomain，外加扫码登录所需的微信/QQ 域名。
///
/// **第三方身份提供方（Google / GitHub / X）不在这张表里**：它们是可选入口，
/// 只有勾选「恢复第三方入口」时才额外放行，见 [`SOCIAL_IDENTITY_HOSTS`]
/// 与 [`host_allowed`]。
const WORKBUDDY_ALLOWED_HOSTS: &[&str] = &[
    "copilot.tencent.com",
    "staging-copilot.tencent.com",
    "codebuddy.cn",
    "workbuddy.cn",
    "codebuddy.ai",
    "staging-codebuddy.tencent.com",
    "workbuddy.ai",
    "staging.workbuddy.ai",
    "tencent.com",
    "qq.com",
    "wechat.com",
    "weixin.qq.com",
    "tenpay.com",
];

/// 「恢复 Google / GitHub 入口」勾选时额外放行的第三方身份提供方域名。
///
/// ── 为什么必须放行 ────────────────────────────────────────
/// 恢复出来的按钮点击后**不在 iframe 内跳转**：登录页的 `handleAuthLogin` 做的是
/// `window.parent.location.href = url`（顶层跳转，实测）。也就是整个登录窗口会
/// 走去 Google / GitHub，登录完成后再经 Keycloak broker 回调跳回 workbuddy.ai。
/// 这些域名不在白名单里就会被 `host_allowed` 静默拦下，症状是「点了 Google 登录
/// 窗口一片空白」——正是 `allowed_hosts` 注释里警告过的那类难查故障。
///
/// ── 名单怎么来的 ──────────────────────────────────────────
/// 实测点击 Google 登录后的落点是 `accounts.google.com`（授权页），GitHub 同理
/// 走 `github.com`。其余条目是两家登录链路上的常规跳转与静态资源域
/// （Google 的 gstatic 承载登录页资源，GitHub 的 githubusercontent 承载头像等），
/// 少了它们会出现「页面能到、但资源加载不全」的半残状态。
const SOCIAL_IDENTITY_HOSTS: &[&str] = &[
    "accounts.google.com",
    "accounts.youtube.com",
    "google.com",
    "gstatic.com",
    "googleusercontent.com",
    "github.com",
    "githubusercontent.com",
    "githubassets.com",
    "twitter.com",
    "x.com",
    "twimg.com",
];

/// 小浣熊登录窗口允许导航的域名。
///
/// ── 为什么不是「只有 xiaohuanxiong.com」──────────────────────
/// 登录页本身在 `https://xiaohuanxiong.com/code/authorize`，但它把验证码 / 滑块
/// 之类的交互托管在第三方（阿里云、腾讯、百度都有），跳过去再跳回来是正常路径。
/// 所以这份清单**逐字取自原项目的 `LOGIN_ALLOWED_HOSTS`**（`desktop/main.cjs`）——
/// 那是同一条登录链路上经过实际使用验证的白名单，不是猜的；凭「同域就够」的
/// 判断砍成一个域名，会让「验证码加载不出来、登录窗口停在白屏」变成一个
/// 只有用户能碰到的新故障。
///
/// `RACCOON_MAIN_SITE_URL` 指向别处（测试环境）时这份清单**不跟着变**：
/// 一处能改导航白名单的配置项等于没有白名单，测试环境请改这里并重新编译。
const RACCOON_ALLOWED_HOSTS: &[&str] = &[
    "xiaohuanxiong.com",
    "sensetime.com",
    "aliyun.com",
    "aliyuncs.com",
    "alicdn.com",
    "qq.com",
    "baidu.com",
];

/// 小浣熊回调的形态（`office-raccoon://auth/callback`），与后端
/// `raccoon::oauth` 里的三个常量必须一致（那边负责最终校验，这里只做识别）。
const RACCOON_CALLBACK_SCHEME: &str = "office-raccoon";
const RACCOON_CALLBACK_HOST: &str = "auth";
const RACCOON_CALLBACK_PATH: &str = "/callback";

/// Qoder 与 CatPaw 登录窗口允许导航的域名：**不限制**。
///
/// ── 为什么这两家不设域名白名单 ───────────────────────────────
/// 两家都会跳出自己的域，且跳转主机不可穷举：
///   - Qoder 的登录入口按用户选择跳到第三方身份提供方（Google / GitHub），
///     授权页本身在 `qoder.com`，完整 SSO 链路的跳转主机列不全；
///   - CatPaw 走美团 passport（`passport.meituan.com` → `settoken` →
///     `catpaw.meituan.com` 的 `login-callback`），沿途还会跳微信 / 支付宝
///     这类扫码登录，第三方名单同样没有尽头。
///
/// 而 `on_navigation` 返回 false 是**静默拦下**：漏一个主机就表现为「窗口打开
/// 但一片空白」或「点了登录没反应」这种极难排查的故障 —— CatPaw 首次接入时
/// 正是因为漏了这一分支、落进默认分支拿到 WorkBuddy 的白名单而白屏。
///
/// 放行的代价在这两家可以接受：两者的凭证都换不出「别人手里的东西」——
/// Qoder 的授权码要靠只在网关进程内的 PKCE verifier 才能兑换（见
/// `providers::qoder::oauth`）；CatPaw 的 token 由上游直接 POST 到本机网关的
/// loopback 端口，且回调要过一次性 state 逐字校验（见 `core::login::catpaw`）。
/// 且窗口用的是独立临时数据目录（`login_profile`），不携带本机任何登录态。
///
/// ── 为什么 workbuddy / 小浣熊仍然白名单 ─────────────────────
/// 那两家的登录链路是固定的几个站点（腾讯系 / 商汤系 + 各自的验证码托管方），
/// 能列全；白名单在这里是免费的额外一层约束，就不放弃。
///
/// ── AutoClaw 国际版为什么不设限（务必读）───────────────────
/// 它的登录页与身份提供方都不在我们的名单里（Zai 的授权页、Google 的
/// `accounts.google.com`），而**更要紧的是回调落在本机**：授权完成后浏览器会
/// **顶层导航到 `http://localhost:<登记端口>/auth/callback-zai|google`**
/// （z.ai 的白名单只认官方客户端那四个端口）。
/// 那个 loopback 地址一旦被白名单拦下，症状是「用户明明登录成功、插件却永远
/// 等不到授权码」—— 与 [`is_login_callback`] 注释里警告过的那类静默故障同形，
/// 而这次连回调识别都救不了它：回调本身就是一次普通 HTTP 导航，
/// 没有任何「非本机协议」的特征可供识别，只能在白名单这一层放行。
/// （那个端口由**插件**绑定并收下回调，壳侧不参与 —— 见插件
/// `autoclaw/callback_server.rs`。因此它必须被放行到这里。）
fn allowed_hosts(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "raccoon" => Some(RACCOON_ALLOWED_HOSTS),
        "doubaowork" => Some(&["doubao.com", "feishu.cn", "larksuite.com"]),
        // CatPaw / Qoder / Cline / AutoClaw 都不设限（理由见上）；**新加
        // provider 时不要让它落到默认分支** —— 那会静默沿用 WorkBuddy 的
        // 白名单，症状是登录窗口白屏（AutoClaw 那家还会连回调一起拦掉）。
        //
        // Cline 尤其要注意：它的授权页在 `authkit.cline.bot`，而确认动作可能被
        // 身份提供方接管（WorkOS AuthKit 会按账号配置跳到 Google / GitHub / SSO
        // 等不可穷举的主机）—— 与 Qoder 同一情形，白名单列不全。
        //
        // AutoClaw 的两个地区**都列出来**：国内版目前走不到这条链（它没有
        // 网页登录），但一起列上是有意的 —— 只列国际版的话，哪天国内版也接上
        // OAuth 就会落进默认分支拿到 WorkBuddy 的白名单，而那个故障极难查。
        // Accio 的两个地区也都不设限：登录站点（www.accio.com / www.accio-ai.com）
        // 可能把用户交给不可穷举的身份提供方（Google / 阿里账号 / 手机验证码链路），
        // 与 Qoder / AutoClaw 同一情形。
        //
        // ZCode 的两个地区同样不设限：授权页在 `zcode.z.ai`，而它按用户选择的
        // 登录方式（Z.ai 账号 / Google / 国内版手机号或邮箱）继续跳到各自的身份
        // 提供方，主机不可穷举。**必须显式列出** —— 落进默认分支会拿到 WorkBuddy
        // 的白名单，症状正是上面警告的那种：窗口一片空白，而日志上什么也看不出。
        // 两个地区都列：它们共用同一个授权域，任缺一个都会在将来复用时踩到。
        //
        // CodeArts 同样不设限：授权页在 `codearts.huaweicloud.com/portal/authorize`，
        // 它会按用户选的登录方式继续跳华为云账号（`account.huaweicloud.com`）、
        // IAM 委托、扫码等不可穷举的主机；最后还要回到**网关自己的** loopback 端口
        // 拿授权码（portal 只认我们给的 port，回调路径由它拼死，见
        // `providers::codearts::oauth::authorize_url`）。那条 loopback 导航一旦被
        // 白名单拦下，症状就是上面警告过的那种：用户在官方页面明明登录成功，
        // 网关却永远等不到码。
        //
        // Trae 必须显式列在这里：落进默认分支会拿到 WorkBuddy 的白名单，
        // 那张表**既没有** `trae.cn`（授权页）**也没有** `127.0.0.1`（回调），
        // 症状正是本文件上面警告的那种 —— 窗口一片空白，日志什么也看不出。
        //
        // Antigravity 同样不设限：授权页在 `accounts.google.com`，而 Google 账号
        // 可能继续跳不可穷举的身份链路（二次验证 / 组织 SSO 等）；更要紧的是
        // 回调落在**网关自己的** loopback 端口
        // （`http://localhost:{网关端口}/oauth-callback`，见
        // `providers::antigravity::oauth`）。那条 loopback 导航一旦被白名单拦下，
        // 症状就是上面警告过的那种静默故障：用户明明授权成功，网关却永远等不到码
        // —— 回调本身就是一次普通 HTTP 导航，没有可供回调识别兜底的协议特征。
        //
        // OfficeAce 同样不设限：授权页在 `auth.huaweicloud.com`，它会按用户选的
        // 登录方式继续跳华为云账号 / 扫码等不可穷举的主机（与 CodeArts 同一情形）。
        // **不用回本机** —— 授权码由网关**轮询云端**取回（`/v1/claw/auth/code`，
        // 见 `providers::officeace::oauth` 的模块头），所以这里没有 CodeArts 那种
        // loopback 回调要放行；但「不设限」仍是必须显式写出的选择（落进默认分支
        // 会拿到 WorkBuddy 的白名单 → 窗口白屏）。
        // 插件登录走的是 `run_dynamic_login`，不查这张表而是用插件申报的
        // `allowed_hosts`，插件那边同样必须申报为空：最后 302 到的云端回调
        // （`agentarts…myhuaweicloud.com/v1/claw/auth/callback`）就是云端记下授权码的
        // 地方，只列 `auth.huaweicloud.com` 会把这一跳静默拦下，表现为
        // 「验证码输完不跳转、轮询一直未就绪」，系统浏览器里却一切正常。
//
        // OrcaTerm（腾讯云遨驰终端）同样不设限：登录窗口开在官方 OAuth 授权页
        // （`orcaterm.com/oauth/authorize`），它会 302 到 `open.weixin.qq.com`
        // 的微信二维码（`qrconnect`），沿途还会拉 `res.wx.qq.com` 的样式与
        // `localhost.weixin.qq.com` 的轮询 —— 主机不可穷举。**显式列出**
        // （落进默认分支会拿到 WorkBuddy 的白名单 → 授权页白屏，日志里什么也
        // 看不出）。
        //
        // AtomCode 同样不设限：授权页由代理给出（`acs.atomgit.com/auth/login`
        // 换来的 `login_url`，实际落在 AtomGit 的账号站点上），之后会按用户选的
        // 登录方式继续跳不可穷举的主机。**不用回本机** —— 凭证由网关**轮询代理**
        // 取回（`auth/check` → `auth/token`，见 `providers::atomcode::oauth` 的
        // 模块头），所以这里没有 loopback 回调要放行；但「不设限」仍是必须显式
        // 写出的选择。
        //
        // LobsterAI 不设限，而且这一条**必须是 None**：它的授权页完成后会
        // **302 回本机**（`http://127.0.0.1:<网关端口>/auth/callback`），那次
        // 导航一旦被白名单拦下，症状就是用户明明授权成功、网关永远等不到码，
        // 而日志里什么都看不出（与 CodeArts / Trae 的 loopback 回调同一情形）。
        // 授权页本身在 `lobsterai.youdao.com`，沿途还可能有微信登录的第三方主机。
        // 千问办公两版的授权页在 `qwenwork.cn` / `.ai`（它会 302 到站点自己的
        // 标准登录页 `/biz/signin`，沿途主机不可穷举）；2026-11-03 起它还有一条
        // **本机回环回调**（`http://127.0.0.1:<插件端口>/callback`，见插件
        // `providers/qoder/authorize.rs`）—— 那条导航被拦下的症状同样是
        // 「授权成功但永远收不到码」。与 Qoder 同组，必须是 None。
        "catpaw" | "qoder" | "qoder-intl" | "qwenwork" | "qwenwork-intl" | "cline-free"
        | "autoclaw"
        | "autoclaw-intl" | "accio" | "accio-cn" | "zcode" | "zcode-intl" | "codearts" | "trae"
        | "kuku" | "antigravity" | "officeace" | "orcaterm" | "atomcode" | "lobsterai" => None,
        // WorkBuddy 的两个地区共用这一张表（表里 `workbuddy.ai` 那一行就是国际站
        // 的登录域）。**显式列出**而不是靠下面的默认分支：上面那条警告要求
        // 「新 provider 落到默认分支」必须是有意的选择，写出来才看得出是选过的
        // （拆家后 `workbuddy-intl` 是新 id，靠默认分支时读者无从判断）。
        "workbuddy" | "workbuddy-intl" => Some(WORKBUDDY_ALLOWED_HOSTS),
        _ => Some(WORKBUDDY_ALLOWED_HOSTS),
    }
}

/// 该 URL 是否允许在登录窗口里导航。
///
/// 注意 `office-raccoon:` 这类自定义协议在这里**一律返回 false**，所以导航拦截里
/// 必须先判回调再判白名单 —— 顺序反了会把回调当成非法导航拒掉，而那种拒绝
/// 和「拦下回调」在 WebView2 眼里是同一个动作，日志里看不出区别，
/// 最终表现为「用户登录成功了但网关一直没拿到 code」。
///
/// `social_restore` 勾选时对 WorkBuddy 国际版额外放行 [`SOCIAL_IDENTITY_HOSTS`]：
/// 恢复出来的 Google / GitHub 按钮做的是顶层跳转，不放行就会白屏（理由见该常量）。
fn host_allowed(url: &url::Url, provider: &str, social_restore: bool) -> bool {
    if provider == "deepseek-web" {
        return url.as_str() == "about:blank" || crate::deepseek_login::allowed(url);
    }
    if provider == "doubaowork" {
        return url.as_str() == "about:blank" || crate::doubaowork_login::allowed(url);
    }
    if let Some(region) = crate::server::core::providers::monkeycode::Region::from_provider_id(provider) {
        return url.as_str() == "about:blank" || crate::monkeycode_login::allowed(url, region);
    }
    match url.scheme() {
        "about" | "data" => true,
        "https" | "http" => {
            let Some(allowed) = allowed_hosts(provider) else {
                // 不限制主机（Qoder：身份提供方不可穷举，理由见 allowed_hosts）
                return true;
            };
            let Some(host) = url.host_str() else {
                return false;
            };
            let host = host.to_lowercase();
            let matched = |list: &[&str]| {
                list.iter()
                    .any(|item| host == *item || host.ends_with(&format!(".{item}")))
            };
            // `social_restore` 到这里已经是**最终答案**（调用方把「WorkBuddy
            // 系 + 国际版 + 用户勾选」三件事合成一个布尔值传进来，见
            // `run_embedded` 的调用点），这里不再重复判 provider —— 重复判的
            // 后果是拆家后国际版（`workbuddy-intl`）被挡住，Google / GitHub
            // 按钮点下去白屏。
            matched(allowed)
                || (social_restore && matched(SOCIAL_IDENTITY_HOSTS))
        }
        // 非 http(s) 的其它协议一律拒绝（除了上面的 about / data）：
        // 白名单之外的自定义协议在 WebView2 里会被交给系统处理，不该由登录页触发
        _ => false,
    }
}

/// 这个 URL 是不是本 provider 的登录回调（逐项比对 scheme/host/path）。
///
/// host 不区分大小写：自定义协议在 `url` crate 里走 opaque host 解析，不像
/// http(s) 那样被规范化成小写，`office-raccoon://AUTH/callback` 会原样保留。
/// 这里只是**识别**（后端 `raccoon::oauth::parse_callback_code` 才是最终校验，
/// 它有一模一样的口径）；两边都宽一点，避免同一个 URL 在壳与后端得到不同结论。
///
/// **只有小浣熊与 OrcaTerm 走自定义协议回调**：workbuddy 的凭证由后端轮询上游
/// 取回，Qoder 走设备授权轮询（见 `providers::qoder::oauth`），两家都没有自定义
/// 协议回调 —— 别把「没有回调」误写成「什么都算回调」。
///
/// ── OrcaTerm 为什么也算（本轮修正）───────────────────────────
/// 它的授权页是官方桌面端那条链，回调固定为
/// `orcaterm://oauth_callback?session_id=…`（见
/// `providers/orcaterm/login.rs` 模块头）。那个 URL 里的 `session_id` 是
/// **我们自己生成的一次性凭据**，后端据此换令牌 —— 壳侧必须把它截下来
/// （放行给系统 = 本机没装官方客户端时是一个错误页，登录永远收不了尾）。
fn is_login_callback(url: &url::Url, provider: &str) -> bool {
    if provider == "orcaterm" {
        let host_matches = url
            .host_str()
            .map(str::to_ascii_lowercase)
            .is_some_and(|host| host == "oauth_callback");
        return url.scheme() == "orcaterm" && host_matches;
    }
    if provider != "raccoon" {
        return false;
    }
    let host_matches = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .is_some_and(|host| host == RACCOON_CALLBACK_HOST);
    url.scheme() == RACCOON_CALLBACK_SCHEME && host_matches && url.path() == RACCOON_CALLBACK_PATH
}

/// 归一化前端传来的 provider id（缺省 workbuddy，只认这五家）。
///
/// ── 为什么 Cline 只列「网页登录」这一条路 ─────────────────────
/// 它的设备授权登录走的就是这条 IPC（壳侧把授权页开出来、后端轮询换令牌），
/// 与 Qoder 的设备授权同形；手工填凭证与导入桌面端登录态都不经过这里
/// （那两条走 `POST /api/accounts`）。
fn normalize_provider(provider: &str) -> Result<&'static str, String> {
    if let Some(region) = crate::server::core::providers::monkeycode::Region::from_provider_id(provider.trim()) {
        return Ok(region.provider_id());
    }
    match provider.trim() {
        "" | "workbuddy" => Ok("workbuddy"),
        // WorkBuddy 国际版（2026-10 拆家后是独立 provider）：面板那块
        // 「账号版本」分段按选中项算 provider id，国际版登录走的是同一个
        // 内嵌窗口流程，差别只在后端按它落哪一组账号。**这一条不能少** ——
        // 少了它前端会收到「未知的 provider」而登录按钮直接失败。
        "workbuddy-intl" => Ok("workbuddy-intl"),
        "raccoon" => Ok("raccoon"),
        "doubaowork" => Ok("doubaowork"),
        // Qoder 两个地区（2026-10 拆家后是独立 provider）：设备授权两站同构，
        // 壳侧只透传 provider id，地区由后端按 id 反查（与 ZCode 同款）。
        "qoder" => Ok("qoder"),
        "qoder-intl" => Ok("qoder-intl"),
        // 千问办公两版：**与 Qoder 同一套设备授权协议**（授权地址由插件按站点
        // 现拼、轮询设备令牌取凭据，见 `providers::qoder::oauth`），所以同样是
        // 壳侧只透传 provider id、站点由插件按 id 反查。**这一条不能少** ——
        // 少了两版的「网页登录」点下去就是「不支持网页登录的提供商：qwenwork」。
        "qwenwork" => Ok("qwenwork"),
        "qwenwork-intl" => Ok("qwenwork-intl"),
        "catpaw" => Ok("catpaw"),
        "cline-free" => Ok("cline-free"),
        "autoclaw" | "autoclaw-intl" => Ok("autoclaw-intl"),
        // Accio 两个地区：授权地址由后端适配器拼（PKCE），壳侧只负责开窗口与
        // 轮询 —— 与 workbuddy / Qoder 同一条路。地区由 **provider 本身**决定
        // （两家 provider），壳侧不做归一。
        "accio" => Ok("accio"),
        "accio-cn" => Ok("accio-cn"),
        // ZCode 两个地区：授权地址由**后端**问上游拿（`/oauth/cli/init`），
        // 壳侧只负责开窗口与轮询 —— 与 Qoder / Cline 的设备授权同一条路。
        //
        // 这一家特别注意：它的授权页**没有任何回调落到本机**
        // （见 `providers::zcode::oauth` 的模块头），授权结果由 ZCode 服务端
        // 记录。而本文件的等待机制本来就只看后端 `/api/session/login/wait`
        // 的轮询结果（见 `poll_once` 与 `run_embedded` 的等待循环），不依赖
        // 窗口捕获到回调 —— 因此这条链路天然适配：窗口最后停在 `zcode://`
        // 上打不开，也**不影响**登录判定。
        "zcode" => Ok("zcode"),
        "zcode-intl" => Ok("zcode-intl"),
        // CodeArts（华为云码道）：授权地址由**后端适配器**现拼（PKCE + 回调 URL，
        // 见 `providers::codearts::oauth::authorize_url`），壳侧只负责开窗口与
        // 轮询 —— 与 ZCode 同一条路。它的回调由 portal 拼成
        // `http://127.0.0.1:<网关端口>/oauth/callback` 落回网关自己，所以窗口
        // **必须允许**导航到本机端口（见下面 allowed_hosts 的同一条）。
        "codearts" => Ok("codearts"),
        // LobsterAI（网易有道「有道龙虾」）：授权地址由**后端适配器**现拼
        // （门户的 hash 路由 + `redirect_uri` 指向网关自己那个 loopback 端口，
        // 见 `providers::lobsterai::oauth::build_authorize_url`），壳侧只负责
        // 开窗口与轮询 —— 与 CodeArts 同一条路。它的回调落在
        // `http://127.0.0.1:<网关端口>/auth/callback`（**裸路径**，理由见
        // `http.rs` 那条路由的注释），所以窗口**必须允许**导航到本机端口，
        // 见下面 allowed_hosts 的同一条。
        "lobsterai" => Ok("lobsterai"),
        // Trae（SOLO CN）：授权地址由**后端**问上游 guidance 拼（PKCE + 回调 URL），
        // 壳侧只负责开窗口与轮询 —— 与 ZCode 同一条路。特别地，它的回调落在
        // `http://127.0.0.1:<随机端口>/authorize`（网关自己监听的那台 loopback，
        // 上游把这个地址按正则逐字校验），所以窗口**必须允许**导航到本机端口，
        // 否则用户点完授权、回调请求根本发不出去（见下面 allowed_hosts 的同一条）。
        "trae" => Ok("trae"),
        // Antigravity：授权地址由**后端适配器**本地拼（Google OAuth 授权码，
        // 见 `providers::antigravity::oauth::build_authorize_url`），壳侧只负责
        // 开窗口与轮询 —— 与 CodeArts 同一条路。回调落在
        // `http://localhost:{网关端口}/oauth-callback`（网关自己登记给 Google 的
        // redirect_uri），所以窗口**必须允许**导航到本机端口（见下面
        // allowed_hosts 的同一条），否则用户授权成功后网关永远等不到码。
        "antigravity" => Ok("antigravity"),
        // KukuAI（百度通行证）：授权地址由**后端适配器**拼（客户端同款登录页
        // `passApi/html/loginMerge.html`，见 `providers::kuku::login::build_login_url`），
        // 壳侧负责开窗口（短信自动流程注入脚本；网页登录入口已移除）、并在
        // 登录成功跳转 `success.html` 后读 Cookie 存储交回网关
        // （`POST /api/session/login/kuku/complete`，见 `run_embedded` 的
        // 等待循环与 `submit_kuku_login`）。
        "kuku" => Ok("kuku"),
        // OfficeAce（华为云果办 / OfficeClaw）：授权地址由**后端适配器**现拼
        // （先向云端要 state，见 `providers::officeace::oauth`），壳侧只负责开窗口
        // 与轮询 —— 与 ZCode / CodeArts 同一条路。它的授权码由网关**轮询云端**
        // 取回（云端回调页不往本机跳），所以窗口最后停在云端页上也不影响登录判定。
        "officeace" => Ok("officeace"),
        // OrcaTerm（腾讯云遨驰终端）：地址由**后端适配器**返回（官方 OAuth 授权页，
        // 它会 302 到微信二维码），壳侧负责开窗口并把回调
        // `orcaterm://oauth_callback?session_id=…` 交回网关换令牌
        // （见 `start_orcaterm` 与 `providers/orcaterm/login.rs` 的模块头）。
        "orcaterm" => Ok("orcaterm"),
        // AtomCode（AtomGit / GitCode）：授权地址由**后端适配器**向代理现取
        // （`providers::atomcode::oauth`），壳侧只负责开窗口与轮询 —— 与
        // ZCode / OfficeAce 同一条路。它的授权回调由代理自己在
        // `acs.atomgit.com/callback` 终结、**永远不回到本机**，授权结果由网关
        // 轮询代理判定（`auth/check` → `auth/token`），所以窗口最后停在代理页上
        // 也不影响登录判定，壳侧既不用捕获自定义协议也不用转交回调。
        //
        // **这一条不能少**：前端（`add-account-configs.ts` 的 ATOMCODE）早就把
        // 「网页登录」按钮画出来了，缺了它点下去就是
        // 「登录失败：不支持网页登录的提供商：atomcode」。
        "atomcode" => Ok("atomcode"),
        other => Err(format!("不支持网页登录的提供商：{other}")),
    }
}

/// AutoClaw OAuth 登录：**授权地址已经由前端拿好了**，这里只负责开窗口 + 等待。
///
/// ── 为什么这条与另外五家的形态都不一样 ───────────────────────
/// 那五家的授权地址要么由后端问上游拿（workbuddy / CatPaw / Qoder / Cline），
/// 要么本地拼（小浣熊），壳侧统一做「POST /start → 拿 authUrl → 开窗口」。
/// AutoClaw 国际版多出一个**必须在浏览器里完成的强制风控验证码**（阿里云
/// 浏览器端 SDK，见 `providers::autoclaw::oauth` 的模块头），而主窗口就是
/// 那个浏览器环境 —— 于是顺序被倒过来：**前端先跑验证码、带着参数调网关拿
/// 授权地址，再把地址交给壳开窗口**。
///
/// 因此壳侧这条命令的入参是 `state` + `authUrl`（而不是让壳自己去
/// `/login/start`）—— 那两个值前端已经拿到了，再让壳问一次等于把同一次登录
/// 发起两遍（网关侧会登记两个任务，而回调只认其中一个）。
///
/// ── 回调不需要壳侧识别 ──────────────────────────────────────
/// 授权码由浏览器**直接 302 到本机网关的 loopback 端口**
/// （`navigate_uri` 就是网关自己的地址），因此壳侧既不用捕获自定义协议、
/// 也不用转交回调 —— 与 CatPaw 那条同一形态（见 `core::login::catpaw`）。
/// 这也意味着 `mode = "external"`（系统浏览器）**同样可用**：
/// 回调落在本机网关，与浏览器在哪无关。
pub async fn start_autoclaw_oauth(
    app: &AppHandle,
    state: String,
    auth_url: String,
    mode: &str,
    connection: Option<String>,
) -> Result<serde_json::Value, String> {
    if state.trim().is_empty() || auth_url.trim().is_empty() {
        return Err("缺少登录状态或授权地址，请重新发起".to_string());
    }
    let target = LoginTarget::current(connection.as_deref())?;
    let use_external = mode == "external";
    let mode_id = if use_external { "external" } else { "embedded" };
    {
        let state_guard = app.state::<crate::state::AppState>();
        let mut guard = state_guard.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: state.clone(),
            edition: "intl".into(),
            mode: mode_id.into(),
            provider: "autoclaw-intl".to_string(),
            connection: target.connection().map(str::to_string),
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode_id.into()),
            edition: Some("intl".into()),
            provider: Some("autoclaw-intl".to_string()),
        },
    );

    let result = if use_external {
        open_external(app, &target, &auth_url, "AutoClaw 国际版登录页", &state).await
    } else {
        // social_restore 传 false：那项能力只属于 WorkBuddy 的登录页。
        // provider 传 "autoclaw-intl"：它决定白名单（这家不设限，见 allowed_hosts
        // 的 AutoClaw 段 —— 回调落在 loopback，设限会把回调一起拦掉）。
        run_embedded(
            app,
            &target,
            "autoclaw-intl",
            &auth_url,
            "登录 AutoClaw 国际版账号",
            &state,
            false,
            None,
            false,
        )
        .await
    };
    if result
        .as_ref()
        .map(|value| value.get("ok").and_then(serde_json::Value::as_bool))
        != Ok(Some(true))
    {
        let _ = target
            .call(
                "POST",
                "/api/session/login/cancel",
                Some(&json!({ "state": state })),
            )
            .await;
    }
    clear_active_login(app, &state);
    result
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginState {
    pub active: bool,
    pub mode: Option<String>,
    pub edition: Option<String>,
    /// 进行中登录的 provider（前端据此复位正确的按钮，见 applyLoginState 的调用点）
    pub provider: Option<String>,
}

pub fn current_login(app: &AppHandle) -> Option<ActiveLogin> {
    app.state::<crate::state::AppState>()
        .login
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

/// 把登录进行状态推给渲染层（弹窗按钮据此启用/禁用与显示取消）
fn emit_login_state(app: &AppHandle, state: LoginState) {
    let _ = app.emit("login:state", state);
}

/// 一次 `/wait` 的结果分类。
///
/// ── 为什么要把「任务失败」与「本地网关暂时读不到」分开 ────────
/// 原来的实现把两者都当成「打印一行、继续轮询」，于是**任何**失败都要等到
/// 5 分钟超时才反馈给用户，而且文案是「等待超时」——用户看不到真实原因
/// （小浣熊那边尤其明显：state 校验失败、授权码已失效都会被这条超时盖掉）。
/// 现在：任务已落定（done + error）就立刻结束等待并透出真实文案；
/// 只有传输层错误（本地网关瞬时不可达）才继续重试 —— 那类错误下一拍自愈，
/// 提前放弃反而会把一次正常的登录掐断。
enum PollOutcome {
    /// `{pending:true,hint?}`；缺少明确 done 的响应也按等待处理。
    Pending(Option<String>),
    /// `{done:true, …}` —— 携带任务载荷（`{account, warning…}`，登录收尾
    /// 时透传给前端，例如 KukuAI 的「凭证已落库但未通过上游复核」警告）。
    Done(serde_json::Value),
    /// `{done:true, error:…}` —— 终态，文案原样给用户
    Failed(String, Option<Value>),
    /// 读不到结果：本地网关的传输层错误（连接失败 / 非 2xx 信封）。
    ///
    /// 仍然带文案，因为其中一类**不是**「稍后会自愈」：用户取消或任务过期时
    /// 后端把任务从表里删掉，`/wait` 回 404「登录任务不存在或已过期」。
    /// 那种情况必须结束等待（见 `task_gone`），否则关掉弹窗后这个循环会一直
    /// 转到 5 分钟超时 —— 表现为「取消后要等 5 分钟按钮才恢复」。
    Unreachable(String),
}

/// 读一次后端登录状态。
async fn poll_once(target: &LoginTarget, state: &str) -> PollOutcome {
    let query = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("state", state);
        query.finish()
    };
    let path = format!("/api/session/login/wait?{query}");
    let value = match target.call("GET", &path, None).await {
        Ok(value) => value,
        Err(error) if target::is_session_lost_error(&error) => {
            return PollOutcome::Failed(error, None);
        }
        Err(error) => return PollOutcome::Unreachable(error),
    };
    if value.get("pending").and_then(serde_json::Value::as_bool) == Some(true)
        || value.get("pending").is_some_and(serde_json::Value::is_object)
        || value.get("done").and_then(serde_json::Value::as_bool) != Some(true)
    {
        let hint = value.get("hint").or_else(|| value.pointer("/pending/hint"))
            .and_then(serde_json::Value::as_str).map(str::to_string);
        return PollOutcome::Pending(hint);
    }
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return PollOutcome::Failed(error.to_string(), value.get("diagnostic").cloned());
    }
    PollOutcome::Done(value)
}

/// 判断一条等待期错误是不是「任务已被后端清理」（取消 / 过期）。
/// 这两种情况下后端把任务从表里删掉了，`/wait` 回 404「登录任务不存在或已过期」。
fn task_gone(message: &str) -> bool {
    !target::is_session_lost_error(message)
        && (message.contains("登录任务不存在") || message.contains("已过期"))
}

fn close_login_windows(app: &AppHandle, login_state: &str) {
    let base = login_window_label(login_state);
    let prefix = format!("{base}-");
    for (label, window) in app.webview_windows() {
        if label == base || label.starts_with(&prefix) {
            let _ = window.destroy();
        }
    }
}

/// 远端切换服务器或重新登录/登出时中止残留的本机登录窗口，不向已变化的会话补发取消请求。
pub(crate) fn abort_active_for_session_change(app: &AppHandle) {
    let active = current_login(app);
    let control = app
        .state::<crate::state::AppState>()
        .login_cancel
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(item) = control {
        item.cancel.cancel();
    }
    if let Some(active) = active {
        close_login_windows(app, &active.state);
        clear_active_login(app, &active.state);
    }
}

/// 通知后端中止轮询；用于用户关窗/点取消
pub async fn cancel(
    app: &AppHandle,
    target_state: Option<&str>,
    connection: Option<&str>,
) -> Result<bool, String> {
    let target_id = target_state.map(str::trim).filter(|s| !s.is_empty());
    let active = current_login(app);
    let control = app
        .state::<crate::state::AppState>()
        .login_cancel
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(active) = active {
        let matched_control = control.as_ref().filter(|item| item.state == active.state);
        if let Some(expected) = target_id {
            let matches_request = matched_control
                .is_some_and(|item| !item.request_id.is_empty() && item.request_id == expected);
            if active.state != expected && !matches_request {
                if !expected.starts_with("starting-") && !expected.starts_with("req-") {
                    let target = LoginTarget::current(connection)?;
                    let res = target
                        .call(
                            "POST",
                            "/api/session/login/cancel",
                            Some(&json!({ "state": expected })),
                        )
                        .await;
                    return Ok(res
                        .ok()
                        .and_then(|v| v.get("canceled").and_then(Value::as_bool))
                        .unwrap_or(false));
                }
                return Ok(false);
            }
        }
        let target = LoginTarget::from_active(&active);
        if let Some(item) = matched_control {
            item.cancel.cancel();
        }
        close_login_windows(app, &active.state);
        clear_active_login(app, &active.state);
        let mut body = json!({ "state": active.state });
        if let Some(item) = matched_control.filter(|item| !item.request_id.is_empty()) {
            body["requestId"] = json!(item.request_id);
        }
        let _ = target.call("POST", "/api/session/login/cancel", Some(&body)).await;
        return Ok(true);
    }
    if let Some(expected) = target_id {
        let target = LoginTarget::current(connection)?;
        let res = target
            .call(
                "POST",
                "/api/session/login/cancel",
                Some(&json!({ "state": expected, "requestId": expected })),
            )
            .await;
        return Ok(res
            .ok()
            .and_then(|v| v.get("canceled").and_then(Value::as_bool))
            .unwrap_or(false));
    }
    Ok(false)
}

/// 启动插件声明的登录方式，保留本机窗口捕获与受控托管流程。
pub async fn start_with_options(
    app: &AppHandle,
    edition: String,
    mode: String,
    provider: String,
    social_restore: bool,
    options: Option<Value>,
    connection: Option<String>,
) -> Result<Value, String> {
    let provider = provider.trim().to_string();
    if provider.is_empty() { return Err("缺少提供商身份，请从添加账号页面重新选择".into()); }
    let Some(options) = options.filter(|value| value.is_object()) else {
        return Err("请从添加账号页面选择当前提供商声明的登录方式；旧版默认登录入口已停止支持。".into());
    };
    if options.get("methodIndex").and_then(Value::as_u64)
        .filter(|index| *index <= 9_007_199_254_740_991).is_none() {
        return Err("登录方式索引必须是非负安全整数".into());
    }
    let target = LoginTarget::current(connection.as_deref())?;
    if provider == "deepseek-web" {
        if current_login(app).is_some() {
            return Err("已有登录流程在进行，请先完成当前登录或等待超时".into());
        }
        if mode == "external" {
            return Err("DeepSeek 自动网页登录需要桌面内嵌窗口；系统浏览器登录后请使用粘贴令牌。".into());
        }
        return crate::deepseek_login::start(app, &options, &target).await;
    }
    target.wait_ready().await?;
    let provider = provider.as_str();
    // 远端模式下插件全部运行在远端服务器，本机未加载插件目录，合法性由远端 /login/start 判定。
    if !target.is_remote() && !crate::server::core::providers::is_executable_provider(provider) {
        return Err(format!("提供商未在运行时目录中登记：{provider}"));
    }
    let mut request = json!({
        "provider": provider, "edition": edition, "mode": mode,
        "socialRestore": social_restore, "options": options,
    });
    // HTTP 新契约带完整 options，同时兼容当前 API 的平铺读取。缺省字段不补
    // null（inputs 缺省是 {}，proxy 的显式 null 则必须保留为直连）。
    for key in ["methodIndex", "inputs", "proxy", "locale"] {
        if let Some(value) = options.get(key) { request[key] = value.clone(); }
    }
    if provider == "raccoon" && mode == "external" {
        request["callbackOrigin"] = json!(target.raccoon_callback_origin()?);
    }
    target.prepare_session().await?;
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|_| "无法生成登录流程标识")?;
    let reservation = format!("starting-{}", nonce.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    let request_id = options
        .get("requestId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| reservation.clone());
    request["requestId"] = json!(request_id);
    let cancel_signal = crate::state::LoginCancel::new();
    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        if guard.is_some() {
            return Err("已有登录流程在进行，请先完成当前登录或等待超时".into());
        }
        *guard = Some(ActiveLogin {
            state: reservation.clone(), edition: edition.clone(), mode: mode.clone(),
            provider: provider.into(),
            connection: target.connection().map(str::to_string),
        });
        if let Ok(mut cancel_guard) = state.login_cancel.lock() {
            *cancel_guard = Some(crate::state::PendingLoginControl {
                state: reservation.clone(),
                request_id: request_id.clone(),
                cancel: cancel_signal.clone(),
            });
        };
    }
    emit_login_state(app, LoginState {
        active: true, provider: Some(provider.into()), edition: Some(edition.clone()), mode: Some(mode.clone()),
    });
    let request_generation = target.session_revision();
    let request_started = tokio::time::Instant::now();
    // 稍微宽于后端插件 RPC 的 120s 超时，确保真实插件/本地 CLI 错误先返回而不是在 60s 被网关调用超时掩盖。
    let response = tokio::select! {
        biased;
        _ = cancel_signal.wait() => {
            clear_active_login(app, &reservation);
            return Ok(json!({ "ok": false, "canceled": true }));
        }
        res = target.call_without_auth_replay_with_timeout("POST", "/api/session/login/start", Some(&request), 135_000) => res,
    };
    let mut started = match response {
        Ok(value) => value,
        Err(error) => {
            clear_active_login(app, &reservation);
            if cancel_signal.is_cancelled() {
                return Ok(json!({ "ok": false, "canceled": true }));
            }
            return Err(error);
        }
    };
    if cancel_signal.is_cancelled() {
        if let Some(flow) = started.get("state").or_else(|| started.get("flow")).and_then(Value::as_str).filter(|value| !value.trim().is_empty()) {
            let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow, "requestId": request_id }))).await;
        }
        clear_active_login(app, &reservation);
        return Ok(json!({ "ok": false, "canceled": true }));
    }
    if started.get("managedLogin").and_then(Value::as_bool) == Some(true) {
        if !target.check_session(request_generation) {
            clear_active_login(app, &reservation);
            return Err("管理会话已变化，本次登录资格已失效；不会继续查询或重发原流程。".into());
        }
        let remaining = started.get("remainingMs").and_then(Value::as_u64).unwrap_or(0)
            .min(15 * 60 * 1000).saturating_sub(request_started.elapsed().as_millis() as u64);
        started["remainingMs"] = json!(remaining);
    }
    let Some(flow) = started.get("state").or_else(|| started.get("flow"))
        .and_then(Value::as_str).filter(|value| !value.trim().is_empty())
    else {
        clear_active_login(app, &reservation);
        return Err("后端未返回登录状态".into());
    };
    let auth_url = match started.get("url").or_else(|| started.get("authUrl")) {
        None | Some(Value::Null) => "",
        Some(Value::String(value)) => value.as_str(),
        Some(_) => {
            let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
            clear_active_login(app, &reservation);
            return Err("后端返回的登录链接格式无效".into());
        }
    };
    let managed = started.get("managedLogin").and_then(Value::as_bool) == Some(true);
    if managed && (started["provider"] != provider || started["methodIndex"] != request["methodIndex"]
        || started["flow"] != flow || !auth_url.is_empty() || started["browserMode"] != "none"
        || started["manualCallback"] != false || started["callbackInput"] != "url"
        || started["remainingMs"].as_u64().unwrap_or(0) == 0) {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
        clear_active_login(app, &reservation);
        return Err("托管登录启动信息无效，请重新发起".into());
    }
    let only_external = started.get("externalBrowser").and_then(Value::as_bool) == Some(true);
    let mode_id = if auth_url.trim().is_empty() { "auto" }
        else if only_external || mode == "external" { "external" } else { "embedded" };
    let claimed = {
        let state = app.state::<crate::state::AppState>();
        let claimed = match state.login.lock() {
            Ok(mut guard) if guard.as_ref().is_some_and(|active| active.state == reservation) => {
                *guard = Some(ActiveLogin {
                    state: flow.into(), edition: edition.clone(), mode: mode_id.into(), provider: provider.into(),
                    connection: target.connection().map(str::to_string),
                });
                if let Ok(mut cancel_guard) = state.login_cancel.lock() {
                    if cancel_guard.as_ref().is_some_and(|item| item.state == reservation) {
                        *cancel_guard = Some(crate::state::PendingLoginControl {
                            state: flow.into(),
                            request_id: request_id.clone(),
                            cancel: cancel_signal.clone(),
                        });
                    }
                }
                true
            }
            _ => false,
        };
        claimed
    };
    if !claimed {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
        return Ok(json!({ "ok": false, "canceled": true }));
    }
    let auto_open_browser = options.get("autoOpenBrowser").and_then(Value::as_bool).unwrap_or(true);
    let mut instructions = started.get("instructions").and_then(Value::as_str).unwrap_or("").to_string();
    if only_external && mode == "embedded" && !auth_url.trim().is_empty() {
        if !instructions.is_empty() { instructions.push('\n'); }
        instructions.push_str("此登录方式只支持系统浏览器，已按提供商要求打开；不会伪装成内嵌窗口。");
    }
    emit_login_progress(app, flow, &started, &instructions, None);
    let result = if managed {
        managed_wait::wait(app, &target, provider, flow, &started, &instructions, request_generation).await
    } else {
        run_dynamic_login(app, &target, provider, flow, auth_url, mode_id, auto_open_browser, &started, &instructions).await
    };
    if !managed && result.as_ref().map(|value| value.get("ok").and_then(Value::as_bool)) != Ok(Some(true)) {
        let _ = target.call("POST", "/api/session/login/cancel", Some(&json!({ "state": flow }))).await;
    }
    clear_active_login(app, flow);
    result
}

/// 推送当前登录进度；`login:state` 只含公开状态，已通过白名单校验的系统浏览器授权链接仅通过 `login:progress` 推给界面展示与复制。
fn emit_login_progress(app: &AppHandle, flow: &str, started: &Value, instructions: &str, hint: Option<&str>) {
    emit_login_progress_detail(app, flow, started, instructions, hint, None, None);
}

fn emit_login_progress_detail(
    app: &AppHandle,
    flow: &str,
    started: &Value,
    instructions: &str,
    hint: Option<&str>,
    auth_url: Option<&str>,
    browser_opened: Option<bool>,
) {
    let Some(active) = current_login(app).filter(|active| active.state == flow) else { return; };
    let manual_callback = started.get("manualCallback").and_then(Value::as_bool) == Some(true);
    let callback_input = if manual_callback && started.get("callbackInput").and_then(Value::as_str) == Some("code") {
        "code"
    } else { "url" };
    let managed = started["managedLogin"] == true;
    let mut state_payload = json!({
        "active": true, "provider": active.provider, "edition": active.edition, "mode": active.mode,
        "state": flow, "manualCallback": manual_callback, "callbackInput": callback_input,
        "managedLogin": managed, "methodIndex": started["methodIndex"],
        "remainingMs": started["remainingMs"], "timeoutMs": started["timeoutMs"],
        "instructions": instructions, "hint": hint,
    });
    if managed {
        state_payload["phase"] = started["phase"].clone();
        state_payload["saved"] = started["saved"].clone();
    }
    let mut progress = state_payload.clone();
    if let Some(url) = auth_url.filter(|value| !value.trim().is_empty()) {
        progress["authUrl"] = json!(url);
        if let Some(opened) = browser_opened {
            progress["browserOpened"] = json!(opened);
        }
    }
    let _ = app.emit("login:progress", &progress);
    // 兼容仅订阅 onLoginState 的共享 UI 桥，保持原有公开字段且不附带授权链接。
    let _ = app.emit("login:state", &state_payload);
}

#[derive(Clone)]
struct DynamicNavigation {
    hosts: Vec<String>,
    callbacks: Vec<url::Url>,
    /// 插件申报的**本机登录页**（`127.0.0.1:<port>` 这类）。
    ///
    /// ── 为什么需要单独一列 ──────────────────────────────────
    /// 网关原先只允许「HTTPS 授权页」与「授权地址里登记的回环回调」两种
    /// 地址。有些插件（AStudio）的登录页本身就是回环 HTTP 页面（要跑极验
    /// 滑块），既不是 HTTPS 也不是回调；不单独放行的话点「登录」直接报
    /// 「登录链接不是允许的 HTTPS 站点或合法本机回调地址」。
    /// 只接受**带显式端口的回环主机**，且必须由插件在 `allowedHosts` 里
    /// 明确申报，不放宽任何非回环地址。
    loopback_pages: Vec<(String, u16)>,
}

/// `127.0.0.1:1234` / `localhost:1234` / `[::1]:1234` → (host, port)。
fn loopback_page(value: &str) -> Option<(String, u16)> {
    let text = value.trim().to_ascii_lowercase();
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        if let Some(rest) = text.strip_prefix(host) {
            if let Some(port) = rest.strip_prefix(':') {
                if let Ok(port) = port.parse::<u16>() {
                    if port > 0 {
                        return Some((host.to_string(), port));
                    }
                }
            }
            return None;
        }
    }
    None
}

impl DynamicNavigation {
    fn new(provider: &str, auth: &url::Url, started: &Value) -> Result<Self, String> {
        let raw = match started.get("allowedHosts") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items.iter().map(|value| {
                value.as_str().ok_or("登录域名白名单格式无效".to_string())
                    .map(|text| text.trim().to_string())
            }).collect::<Result<Vec<_>, String>>()?,
            Some(_) => return Err("登录域名白名单格式无效".into()),
        };
        let mut hosts = Vec::new();
        let mut loopback_pages = Vec::new();
        for item in raw {
            if let Some(page) = loopback_page(&item) {
                loopback_pages.push(page);
                continue;
            }
            let host = item
                .trim_start_matches("*.")
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if host.is_empty() { return Err("登录域名白名单含有空主机".to_string()); }
            hosts.push(host);
        }
        let mut callbacks = crate::script_login::loopback_targets(started)?;
        let mut capture = |key: &str, value: &str| {
            if matches!(key, "redirect_uri" | "redirect" | "redirect_url" | "callback_url"
                | "auth_callback_url" | "navigate_uri" | "return_url") {
                if let Ok(callback) = url::Url::parse(value) {
                    if callback.host_str().is_some() && callback.username().is_empty() && callback.password().is_none() {
                        callbacks.push(callback);
                    }
                }
            }
        };
        for (key, value) in auth.query_pairs() { capture(&key, &value); }
        // SPA 授权页也会把 redirect_uri 放在 hash 路由的查询串里。
        if let Some((_, query)) = auth.fragment().and_then(|fragment| fragment.split_once('?')) {
            for (key, value) in url::form_urlencoded::parse(query.as_bytes()) { capture(&key, &value); }
        }
        if started.get("captureCallback").and_then(Value::as_bool) == Some(false) {
            callbacks.clear();
        } else if provider == "raccoon" {
            callbacks.push(url::Url::parse("office-raccoon://auth/callback")
                .map_err(|_| "小浣熊固定回调地址无效")?);
        }
        Ok(Self { hosts, callbacks, loopback_pages })
    }

    fn is_callback(&self, url: &url::Url) -> bool {
        if matches!(url.scheme(), "file" | "javascript" | "data" | "about" | "blob") { return false; }
        if matches!(url.scheme(), "https" | "http") && !self.allows(url) { return false; }
        self.matches_callback(url)
    }

    fn matches_loopback_page(&self, url: &url::Url) -> bool {
        let Some(host) = url.host_str() else { return false; };
        let Some(port) = url.port_or_known_default() else { return false; };
        self.loopback_pages.iter().any(|(page_host, page_port)| {
            host.eq_ignore_ascii_case(page_host) && port == *page_port
        })
    }

    fn matches_callback(&self, url: &url::Url) -> bool {
        url.username().is_empty() && url.password().is_none() && self.callbacks.iter().any(|target| {
            url.scheme() == target.scheme() && url.host_str().zip(target.host_str())
                .is_some_and(|(host, target_host)| {
                    host.eq_ignore_ascii_case(target_host)
                        || (url.scheme() == "http" && target.port().is_some()
                            && is_loopback_host(host) && is_loopback_host(target_host))
                })
                && url.port_or_known_default() == target.port_or_known_default()
                && (url.path() == target.path()
                    || (url.scheme() == "http" && target.port().is_some()
                        && target.host_str().is_some_and(is_loopback_host)
                        && target.path() == "/"))
                && url.fragment().is_none()
        })
    }

    fn has_local_callback(&self) -> bool {
        self.callbacks.iter().any(|target| {
            !matches!(target.scheme(), "http" | "https")
                || (target.scheme() == "http" && target.host_str().is_some_and(is_loopback_host))
        })
    }

    fn allows(&self, url: &url::Url) -> bool {
        if !url.username().is_empty() || url.password().is_some() { return false; }
        if url.as_str() == "about:blank" { return true; }
        let Some(host) = url.host_str() else { return false; };
        match url.scheme() {
            "https" => self.hosts.is_empty() || self.hosts.iter().any(|item| {
                host.eq_ignore_ascii_case(item) || host.to_ascii_lowercase().ends_with(&format!(".{item}"))
            }),
            // HTTP 只用于授权地址实际登记的回环 callback，或插件明确申报的
            // 本机登录页；仅白名单写 localhost 不够。
            "http" => is_loopback_host(host)
                && (self.matches_callback(url) || self.matches_loopback_page(url)),
            _ => false,
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")
}

fn dumate_login_url(url: &url::Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| matches!(host,
            "console.bce.baidu.com" | "login.bce.baidu.com" | "passport.baidu.com" | "wappass.baidu.com" | "www.dumate.cn"))
}

/// 本次 DuMate 官方窗口的最小 Cookie 投影，不查看用户系统浏览器。
fn dumate_cookie_payload(cookies: &[tauri::webview::Cookie<'static>]) -> Option<String> {
    if cookies.len() > 2048 { return None; }
    let mut rows = Vec::new();
    let mut session = false;
    let mut csrf = false;
    let mut bytes = 0usize;
    for cookie in cookies {
        let Some(domain) = cookie.domain() else { continue; };
        let domain = domain.trim_start_matches('.').to_ascii_lowercase();
        let name = cookie.name();
        let bce = matches!(domain.as_str(), "bce.baidu.com" | "console.bce.baidu.com");
        let baidu = domain == "baidu.com" || domain.ends_with(".baidu.com");
        let product = domain == "dumate.cn" || domain.ends_with(".dumate.cn");
        if !(baidu || product) || !matches!(name,
            "BDUSS" | "BDUSS_BFESS" | "STOKEN" | "STOKEN_BFESS" | "PTOKEN" | "BAIDUID" | "BAIDUID_BFESS"
            | "bce-long-term-sessionid" | "bce-sessionid" | "bce-user-info" | "sec-token") { continue; }
        let value = cookie.value();
        if value.is_empty() || value.len() > 16 * 1024 || value.chars().any(char::is_control)
            || cookie.expires_datetime().is_some_and(|at| at.unix_timestamp() <= chrono::Utc::now().timestamp()) { continue; }
        bytes = bytes.checked_add(name.len() + value.len())?;
        if bytes > 48 * 1024 || rows.len() >= 256 { return None; }
        session |= bce && name == "bce-long-term-sessionid";
        csrf |= bce && name == "bce-user-info";
        let mut row = json!({"name":name,"value":value,"domain":domain,"path":cookie.path().unwrap_or("/")});
        if let Some(at) = cookie.expires_datetime() { row["expirationDate"] = json!(at.unix_timestamp()); }
        rows.push(row);
    }
    if !session || !csrf { return None; }
    serde_json::to_string(&json!({"cookies":rows,"webOrigin":"https://console.bce.baidu.com"})).ok()
}

/// 提交动态登录窗口拦截到的回调 URL；支持多跳授权（如 CodeArts 返回 `nextUrl`）和可重试提示。
async fn submit_dynamic_callback(
    target: &LoginTarget,
    app: &AppHandle,
    window_label: &str,
    policy: &DynamicNavigation,
    seen: &Arc<AtomicBool>,
    login_state: &str,
    callback_url: &str,
) {
    let payload = json!({ "state": login_state, "callbackUrl": callback_url });
    match target
        .call("POST", "/api/session/login/callback", Some(&payload))
        .await
    {
        Ok(reply) => {
            if reply.get("retryable").and_then(Value::as_bool) == Some(true) {
                seen.store(false, Ordering::SeqCst);
                eprintln!("[login] 登录回调未被接受，等待重新授权");
                return;
            }
            if let Some(next_raw) = reply
                .get("nextUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if let Ok(next_url) = url::Url::parse(next_raw) {
                    if next_url.scheme() == "https" && policy.allows(&next_url) {
                        seen.store(false, Ordering::SeqCst);
                        if let Some(window) = app.get_webview_window(window_label) {
                            let _ = window.navigate(next_url);
                        }
                        eprintln!("[login] 登录回调要求继续授权，已跳转下一步页面");
                        return;
                    }
                }
            }
            eprintln!("[login] 已捕获登录回调并提交给网关");
        }
        Err(_) => eprintln!("[login] 提交登录回调失败，请查看登录进度提示"),
    }
}

/// 区分真正的凭据/安全校验拒绝与 WebView2 初始化/跳转期间的瞬时读取失败。
fn is_fatal_cookie_read_error(message: &str) -> bool {
    message.contains("数量异常")
        || message.contains("数量超过读取上限")
        || message.contains("格式无效")
        || message.contains("出现不同 Session")
}

/// 动态流程独立于旧 Cookie/自定义协议支路；空 URL 也有流程，只跳过开页。
async fn run_dynamic_login(
    app: &AppHandle, target: &LoginTarget, provider: &str, flow: &str, auth_url: &str, mode: &str, auto_open_browser: bool,
    started: &Value, instructions: &str,
) -> Result<Value, String> {
    let mut profile = None;
    let mut window = None;
    // 库库只读取本次独立的官方主站窗口，不接受插件自报 Cookie 捕获配置。
    let capture_kuku = provider == "kuku";
    let capture_dumate = provider == "dumate";
    let monkeycode_region = crate::server::core::providers::monkeycode::Region::from_provider_id(provider);
    if let Some(region) = monkeycode_region {
        let expected = match region {
            crate::server::core::providers::monkeycode::Region::Cn => "https://monkeycode-ai.com/login",
            crate::server::core::providers::monkeycode::Region::Intl => "https://monkeycode-ai.net/login",
        };
        if mode != "embedded" || auth_url != expected {
            return Err("MonkeyCode 网页登录需要桌面应用内的对应地区官方窗口，请改用粘贴 Session".into());
        }
    }
    if capture_dumate && (mode == "external" || auth_url != "https://login.bce.baidu.com/?from=oa_dumate&redirect=https%3A%2F%2Fconsole.bce.baidu.com%2F") {
        return Err("百度搭子网页登录需要桌面应用内的官方登录窗口，请改用粘贴 Cookie".into());
    }
    if capture_kuku && (mode == "external" || auth_url != "https://kuku.baidu.com/") {
        return Err("库库网页登录需要桌面应用内的官方主站窗口，请改用粘贴 Cookie".into());
    }
    let managed = started["managedLogin"] == true;
    if !auth_url.trim().is_empty() {
        if auth_url.chars().any(|ch| ch <= '\u{20}' || ch == '\u{7f}') {
            return Err("登录链接包含无效字符".into());
        }
        let auth = url::Url::parse(auth_url).map_err(|_| "登录链接无效")?;
        let policy = DynamicNavigation::new(provider, &auth, started)?;
        if target.is_remote() && policy.matches_loopback_page(&auth) {
            return Err("此登录方式依赖网关本机回环页面，连接远程服务器时无法直接打开；请改用凭证粘贴或其他登录方式。".into());
        }
        if !policy.allows(&auth) { return Err("登录链接不是允许的 HTTPS 站点或合法本机回调地址".into()); }
        if mode == "external" {
            let mut browser_opened = false;
            if auto_open_browser && std::env::var("WORKBUDDY_SKIP_OPEN_BROWSER").as_deref() != Ok("1") {
                open_in_browser(auth_url)?;
                browser_opened = true;
            }
            let mut progress_started = started.clone();
            if target.is_remote() && !managed && policy.has_local_callback() {
                progress_started["manualCallback"] = json!(true);
            }
            emit_login_progress_detail(
                app,
                flow,
                &progress_started,
                instructions,
                None,
                Some(auth_url),
                Some(browser_opened),
            );
        } else {
            let login_profile = LoginProfile::new()?;
            let nav_policy = policy.clone();
            let nav_state = flow.to_string();
            let popup_state = nav_state.clone();
            let seen = Arc::new(AtomicBool::new(false));
            let nav_seen = seen.clone();
            let nav_target = target.clone();
            let popup_target = target.clone();
            let direct_callback = !target.is_remote() && provider == "codearts";
            // 华为云登录页（auth.huaweicloud.com）把 IAM 用户、华为账号、企业联邦等入口
            // 用 window.open(…, "_blank") 打开：
            // - CodeArts 依赖主窗口直连本机回环回调，改道在当前窗口打开；
            // - OfficeAce（果办）依赖原窗口保留 service= 回调链并在登录后跳去云端回调，
            //   改道覆盖当前窗口会把 service= 冲掉，导致登录成功却一直等待回调，因此放行独立 HTTPS 弹窗。
            let codearts_login_page = provider == "codearts";
            let officeace_login_page = provider == "officeace";
            let capture_doubao = provider == "doubaowork";
            let app_for_nav = app.clone();
            let app_for_popup = app.clone();
            let window_label = login_window_label(flow);
            let nav_window_label = window_label.clone();
            let popup_window_label = window_label.clone();
            let built = login_profile
                .apply(WebviewWindowBuilder::new(app, window_label.clone(), WebviewUrl::External(auth)))
                .general_autofill_enabled(false)
                .title(format!("登录 {} 账号", crate::server::core::providers::label_of(provider)))
                .inner_size(1100.0, 820.0).min_inner_size(760.0, 560.0).center()
                .on_navigation(move |url| {
                    if nav_policy.is_callback(url) {
                        if direct_callback { return true; }
                        if !nav_seen.swap(true, Ordering::SeqCst) {
                            let target = nav_target.clone();
                            let app = app_for_nav.clone();
                            let label = nav_window_label.clone();
                            let policy = nav_policy.clone();
                            let seen_flag = nav_seen.clone();
                            let state = nav_state.clone();
                            let callback = url.as_str().to_string();
                            tauri::async_runtime::spawn(async move {
                                submit_dynamic_callback(&target, &app, &label, &policy, &seen_flag, &state, &callback).await;
                            });
                        }
                        return false;
                    }
                    nav_policy.allows(url)
                })
                .on_new_window(move |url, _| {
                    // 华为云等直连回环回调的登录页会把华为账号、IAM、企业联邦与第三方登录通过
                    // window.open / target="_blank" 打开；仅转发回调 URL 会导致点击这些入口
                    // 静默无响应。CodeArts 在当前窗口改道以保持回环捕获，OfficeAce 则放行 HTTPS
                    // 弹窗以保留主窗口的 service= 回调上下文。
                    if (direct_callback && policy.is_callback(&url))
                        || (codearts_login_page && url.as_str() != "about:blank" && !policy.is_callback(&url) && policy.allows(&url))
                    {
                        let handle = app_for_popup.clone();
                        let label = popup_window_label.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(window) = handle.get_webview_window(&label) { let _ = window.navigate(url); }
                        });
                        return tauri::webview::NewWindowResponse::Deny;
                    }
                    if officeace_login_page && url.scheme() == "https" && !policy.is_callback(&url) && policy.allows(&url) {
                        return tauri::webview::NewWindowResponse::Allow;
                    }
                    if capture_doubao && crate::doubaowork_login::allowed(&url) && policy.allows(&url) {
                        return tauri::webview::NewWindowResponse::Allow;
                    }
                    if capture_kuku && kuku_login_url(&url) && policy.allows(&url) {
                        return tauri::webview::NewWindowResponse::Allow;
                    }
                    if monkeycode_region.is_some_and(|region| crate::monkeycode_login::allowed(&url, region)) && policy.allows(&url) {
                        return tauri::webview::NewWindowResponse::Allow;
                    }
                    if capture_dumate && dumate_login_url(&url) && policy.allows(&url) {
                        return tauri::webview::NewWindowResponse::Allow;
                    }
                    if policy.is_callback(&url) && !seen.swap(true, Ordering::SeqCst) {
                        let target = popup_target.clone();
                        let app = app_for_popup.clone();
                        let label = popup_window_label.clone();
                        let policy = policy.clone();
                        let seen_flag = seen.clone();
                        let state = popup_state.clone();
                        let callback = url.as_str().to_string();
                        tauri::async_runtime::spawn(async move {
                            submit_dynamic_callback(&target, &app, &label, &policy, &seen_flag, &state, &callback).await;
                        });
                    }
                    tauri::webview::NewWindowResponse::Deny
                });
            // 豆包工作没有协议回跳；只在本家的独立窗口记录原官方请求设备上下文。
            let built = if provider == "doubaowork" {
                built.initialization_script(crate::doubaowork_login::capture_script())
            } else { built };
            let built = built.build().map_err(|_| "打开登录窗口失败")?;
            let handle = app.clone();
            let state = flow.to_string();
            let close_target = target.clone();
            built.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::CloseRequested { .. }) && login_is_current(&handle, &state) {
                    clear_active_login(&handle, &state);
                    let payload = json!({ "state": state });
                    let target = close_target.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = target.call("POST", "/api/session/login/cancel", Some(&payload)).await;
                    });
                }
            });
            window = Some(built);
            profile = Some(login_profile);
        }
    }
    // pollIntervalMs=0 只说明插件如何完成流程，不能关闭网关 /wait 轮询。
    let interval = Duration::from_millis(started.get("pollIntervalMs").and_then(Value::as_u64)
        .filter(|value| *value > 0).unwrap_or(2_000).clamp(1_000, 30_000));
    let timeout = Duration::from_millis(if managed {
        started["remainingMs"].as_u64().unwrap_or(0).min(15 * 60 * 1000)
    } else {
        started.get("timeoutMs").and_then(Value::as_u64)
            .filter(|value| *value > 0)
            .map(|value| value.clamp(60_000, 15 * 60 * 1000))
            .unwrap_or_else(|| crate::server::core::providers::subscriptions::login_timeout_ms(provider))
    });
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_hint = None;
    let capture_cookie = crate::script_login::captures_wps(provider, mode, started);
    let mut cookie_submitted = false;
    let mut doubao_submitted = false;
    let mut kuku_submitted = false;
    let mut kuku_bduss_seen: Option<((String, String), tokio::time::Instant)> = None;
    let mut kuku_last_log: Option<(usize, bool)> = None;
    let mut dumate_submitted = false;
    let mut dumate_cookie_seen: Option<(String, tokio::time::Instant)> = None;
    let mut monkeycode_submitted = false;
    let mut cookie_read_failures: u32 = 0;
    const MAX_COOKIE_READ_FAILURES: u32 = 15;
    let window_label_for_loop = login_window_label(flow);
    // 窗口刚创建完成时 WebView2 CookieManager/页面尚未就绪，留出短暂缓冲，避免首拍读窗失败直接关窗。
    if window.is_some()
        && (capture_cookie
            || provider == "doubaowork"
            || monkeycode_region.is_some()
            || capture_kuku
            || capture_dumate)
    {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    let result = loop {
        if !login_is_current_for(app, flow, target) { break Ok(json!({ "ok": false, "canceled": true })); }
        if tokio::time::Instant::now() >= deadline { break Err(format!("登录等待超时（{} 分钟），请重试", timeout.as_secs() / 60)); }
        if window.is_some() && app.get_webview_window(&window_label_for_loop).is_none() {
            break Ok(json!({ "ok": false, "canceled": true }));
        }
        if capture_cookie && !cookie_submitted {
            if let Some(window) = &window {
                match crate::script_login::wps_cookie(window).await {
                    Ok(Some(cookie)) if login_is_current_for(app, flow, target) => {
                        cookie_read_failures = 0;
                        let payload = json!({ "state": flow, "callbackUrl": cookie });
                        if target.call("POST", "/api/session/login/callback", Some(&payload)).await.is_err() {
                            break Err("WPS 登录凭据提交失败，请重新发起登录".into());
                        }
                        cookie_submitted = true;
                    }
                    Ok(_) => { cookie_read_failures = 0; }
                    Err(error) => {
                        if app.get_webview_window(&window_label_for_loop).is_none() || !login_is_current_for(app, flow, target) {
                            break Ok(json!({ "ok": false, "canceled": true }));
                        }
                        cookie_read_failures += 1;
                        eprintln!("[login] 读取 WPS 登录窗口 Cookie 暂未就绪（第 {cookie_read_failures} 次）: {error}");
                        if is_fatal_cookie_read_error(&error) || cookie_read_failures >= MAX_COOKIE_READ_FAILURES {
                            break Err("读取 WPS 登录窗口失败，请重试或改用粘贴 Cookie".into());
                        }
                    }
                }
            }
        }
        if provider == "doubaowork" && !doubao_submitted {
            if let Some(window) = &window {
                match crate::doubaowork_login::cookie(window).await {
                    Ok(Some(cookie)) if login_is_current_for(app, flow, target) => {
                        cookie_read_failures = 0;
                        // 先锁本次提交；请求未知时也不重复发送凭据，结果由原/wait回执确认。
                        doubao_submitted = true;
                        let _ = target.call("POST", "/api/session/login/callback",
                            Some(&json!({"state":flow,"callbackUrl":cookie}))).await;
                    }
                    Ok(_) => { cookie_read_failures = 0; }
                    Err(error) => {
                        if app.get_webview_window(&window_label_for_loop).is_none() || !login_is_current_for(app, flow, target) {
                            break Ok(json!({ "ok": false, "canceled": true }));
                        }
                        cookie_read_failures += 1;
                        eprintln!("[login] 读取豆包工作登录窗口 Cookie 暂未就绪（第 {cookie_read_failures} 次）: {error}");
                        if is_fatal_cookie_read_error(&error) || cookie_read_failures >= MAX_COOKIE_READ_FAILURES {
                            break Err("读取豆包工作登录窗口失败，请重新发起或改用凭据导入".into());
                        }
                    }
                }
            }
        }
        if let Some(region) = monkeycode_region.filter(|_| !monkeycode_submitted) {
            if let Some(window) = &window {
                match crate::monkeycode_login::credentials(window, region).await {
                    Ok(Some(credentials)) if login_is_current_for(app, flow, target) => {
                        cookie_read_failures = 0;
                        // 凭据只交给原 flow 一次；网络结果未知时由原 /wait 确认，不重放。
                        monkeycode_submitted = true;
                        let _ = target.call("POST", "/api/session/login/callback",
                            Some(&json!({"state":flow,"callbackUrl":credentials}))).await;
                    }
                    Ok(_) => { cookie_read_failures = 0; }
                    Err(error) => {
                        if app.get_webview_window(&window_label_for_loop).is_none() || !login_is_current_for(app, flow, target) {
                            break Ok(json!({ "ok": false, "canceled": true }));
                        }
                        cookie_read_failures += 1;
                        eprintln!("[login] 读取 MonkeyCode 登录窗口 Cookie 暂未就绪（第 {cookie_read_failures} 次）: {error}");
                        if is_fatal_cookie_read_error(&error) || cookie_read_failures >= MAX_COOKIE_READ_FAILURES {
                            break Err("读取 MonkeyCode 登录窗口失败，请重新发起或改用粘贴 Session".into());
                        }
                    }
                }
            }
        }
        if capture_kuku && !kuku_submitted {
            if let Some(window) = &window {
                if window.url().is_ok_and(|url| kuku_login_url(&url)) {
                    let cookies = match read_window_cookies(window).await {
                        Ok(cookies) => {
                            cookie_read_failures = 0;
                            Some(cookies)
                        }
                        Err(error) => {
                            if app.get_webview_window(&window_label_for_loop).is_none() || !login_is_current_for(app, flow, target) {
                                break Ok(json!({ "ok": false, "canceled": true }));
                            }
                            cookie_read_failures += 1;
                            eprintln!("[login] 读取库库登录窗口 Cookie 暂未就绪（第 {cookie_read_failures} 次）: {error}");
                            if cookie_read_failures >= MAX_COOKIE_READ_FAILURES {
                                break Err("读取库库登录窗口失败，请重新发起或改用粘贴 Cookie".into());
                            }
                            None
                        }
                    };
                    if let Some(cookies) = cookies {
                        let (cookie, bduss_key) = kuku_cookie_snapshot(&cookies);
                        let has_bduss = bduss_key.is_some();
                        if kuku_last_log != Some((cookies.len(), has_bduss)) {
                            eprintln!(
                                "[login] KukuAI Cookie 检测：共 {} 条，BDUSS {}（头长 {}）",
                                cookies.len(),
                                if has_bduss { "已出现" } else { "未出现" },
                                cookie.len()
                            );
                            kuku_last_log = Some((cookies.len(), has_bduss));
                        }
                        if !login_is_current_for(app, flow, target) {
                            break Ok(json!({ "ok": false, "canceled": true }));
                        }
                        if let Some(key) = bduss_key {
                            match &kuku_bduss_seen {
                                Some((previous, since)) if previous == &key && since.elapsed() >= Duration::from_secs(4) => {
                                    // 请求结果未知时不重放 Cookie，成功/失败仅由原任务 /wait 确认。
                                    kuku_submitted = true;
                                    kuku_bduss_seen = None;
                                    eprintln!("[login] KukuAI 会话已稳定，正在交回登录态…");
                                    if let Err(error) = target.call(
                                        "POST",
                                        "/api/session/login/callback",
                                        Some(&json!({"state":flow,"callbackUrl":cookie})),
                                    ).await {
                                        if target.is_remote() {
                                            eprintln!("[login] KukuAI 交回登录态请求未直接成功，将由轮询确认状态");
                                        } else {
                                            eprintln!("[login] KukuAI 交回登录态请求未直接成功: {error}");
                                        }
                                    }
                                }
                                Some((previous, _)) if previous == &key => {}
                                _ => {
                                    kuku_log_bduss_candidates(&cookies);
                                    eprintln!("[login] KukuAI 已发现 BDUSS，等 4 秒让会话稳定后再交回…");
                                    kuku_bduss_seen = Some((key, tokio::time::Instant::now()));
                                }
                            }
                        } else { kuku_bduss_seen = None; }
                    }
                }
            }
        }
        if capture_dumate && !dumate_submitted {
            if let Some(window) = &window {
                if window.url().is_ok_and(|url| dumate_login_url(&url)) {
                    let cookies = match read_window_cookies(window).await {
                        Ok(cookies) => {
                            cookie_read_failures = 0;
                            Some(cookies)
                        }
                        Err(error) => {
                            if app.get_webview_window(&window_label_for_loop).is_none() || !login_is_current_for(app, flow, target) {
                                break Ok(json!({ "ok": false, "canceled": true }));
                            }
                            cookie_read_failures += 1;
                            eprintln!("[login] 读取百度搭子登录窗口 Cookie 暂未就绪（第 {cookie_read_failures} 次）: {error}");
                            if cookie_read_failures >= MAX_COOKIE_READ_FAILURES {
                                break Err("读取百度搭子登录窗口失败，请重新发起或改用粘贴 Cookie".into());
                            }
                            None
                        }
                    };
                    if let Some(cookies) = cookies {
                        if !login_is_current_for(app, flow, target) { break Ok(json!({"ok":false,"canceled":true})); }
                        if let Some(cookie) = dumate_cookie_payload(&cookies) {
                            match &dumate_cookie_seen {
                                Some((previous, since)) if previous == &cookie && since.elapsed() >= Duration::from_secs(4) => {
                                    // 原 flow 的凭据只提交一次；未知提交结果继续由原 /wait 确认。
                                    dumate_submitted = true;
                                    let _ = target.call("POST", "/api/session/login/callback",
                                        Some(&json!({"state":flow,"callbackUrl":cookie}))).await;
                                    dumate_cookie_seen = None;
                                }
                                Some((previous, _)) if previous == &cookie => {}
                                _ => dumate_cookie_seen = Some((cookie, tokio::time::Instant::now())),
                            }
                        } else { dumate_cookie_seen = None; }
                    }
                }
            }
        }
        match poll_once(target, flow).await {
            _ if !login_is_current_for(app, flow, target) => break Ok(json!({ "ok": false, "canceled": true })),
            _ if managed && tokio::time::Instant::now() >= deadline => break Err("托管登录已过期，请重新发起".into()),
            PollOutcome::Pending(hint) => {
                if hint != last_hint {
                    let mut progress = started.clone();
                    if managed { progress["remainingMs"] = json!(deadline.saturating_duration_since(tokio::time::Instant::now()).as_millis() as u64); }
                    emit_login_progress(app, flow, &progress, instructions, hint.as_deref());
                    last_hint = hint;
                }
            }
            PollOutcome::Done(payload) if managed => {
                match result::managed(&payload, provider, flow) {
                    Ok(()) => break Ok(json!({ "ok": true, "payload": payload, "external": mode == "external" })),
                    Err(error) => break Err(error),
                }
            }
            PollOutcome::Done(payload) => break Ok(json!({ "ok": true, "payload": payload, "external": mode == "external" })),
            PollOutcome::Failed(error, Some(diagnostic)) => break Ok(json!({
                "ok": false, "canceled": false, "done": true, "error": error, "diagnostic": diagnostic,
            })),
            PollOutcome::Failed(error, None) => break Err(error),
            PollOutcome::Unreachable(error) if task_gone(&error) => break Ok(json!({ "ok": false, "canceled": true })),
            // 不记录 transport error 原文：它可能含带令牌的 URL。
            PollOutcome::Unreachable(_) => {}
        }
        tokio::time::sleep(interval).await;
    };
    if let Some(window) = window { let _ = window.destroy(); }
    drop(profile);
    result
}

pub(crate) async fn start_provider_login(provider: &str, proxy: Option<Value>) -> Result<Value, String> {
    let metadata = gateway::call("GET", &format!("/api/session/login/methods?provider={provider}&locale=zh-CN"), None).await?;
    let methods: Vec<_> = metadata["methods"].as_array().into_iter().flatten()
        .filter(|method| method["type"] == "oauth" && method["unavailableReason"].is_null())
        .collect();
    let [method] = methods.as_slice() else {
        return Err("该提供商的网页登录方式无法唯一确认，请从添加账号页面选择".into());
    };
    let index = method["methodIndex"].as_u64().ok_or("插件登录方式索引无效")?;
    let mut inputs = serde_json::Map::new();
    for prompt in method["prompts"].as_array().into_iter().flatten() {
        if prompt["optional"] == true || !prompt["when"].is_null() { continue; }
        let Some(key) = prompt["key"].as_str() else { return Err("插件登录输入字段无效".into()); };
        let Some(default) = prompt["default"].as_str().filter(|value| !value.is_empty()) else {
            return Err("该登录方式需要填写信息，请从添加账号页面发起".into());
        };
        inputs.insert(key.to_string(), json!(default));
    }
    let mut request = json!({ "provider": provider, "methodIndex": index, "inputs": inputs, "mode": "embedded", "locale": "zh-CN" });
    if let Some(proxy) = proxy { request["proxy"] = proxy; }
    gateway::call("POST", "/api/session/login/start", Some(&request)).await
}

/// 无方式索引的旧入口不再启动登录。
pub async fn start(
    _app: &AppHandle,
    _edition: String,
    _mode: String,
    _provider: String,
    _social_restore: bool,
    _proxy: Option<Value>,
) -> Result<serde_json::Value, String> {
    Err("请从添加账号页面选择当前提供商声明的登录方式；旧版默认登录入口已停止支持。".into())
}

/// 小浣熊网页登录：内嵌窗口 + 回调由窗口自己捕获提交（见模块头）。
///
/// 只给内嵌窗口一种方式，理由见模块头（系统浏览器模式下自定义协议深链
/// 需要系统注册 `office-raccoon://`，那是官方客户端装的，装了才有）。
async fn start_raccoon(app: &AppHandle, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    let started = start_provider_login("raccoon", proxy).await?;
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
            mode: "embedded".into(),
            provider: "raccoon".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some("embedded".into()),
            edition: None,
            provider: Some("raccoon".to_string()),
        },
    );

    // social_restore 传 false：第三方入口恢复只针对 WorkBuddy 的登录页
    // （`run_embedded` 里也只对 provider == "workbuddy" 注入脚本），小浣熊
    // 没有这个开关概念，直传 false 表明「不参与这项能力」。
    let result = run_embedded(app, &LoginTarget::Local, "raccoon", &auth_url, "登录小浣熊账号", &login_state, false, None, false).await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// KukuAI 网页登录：**百度通行证官方登录页 + 壳侧读 Cookie 存储交回**。
///
/// 与其它家网页登录的差别（见 `providers/kuku/login.rs` 的模块头）：
/// passport 登录成功后的跳转不携带授权码（凭证在 `.baidu.com` 域 Cookie 里），
/// 因此不走「导航拦截 → 提交回调 URL」那条链，而是由壳侧在窗口跳转
/// `success.html` 后读 WebView2 的 Cookie 存储（`BDUSS` 是 HttpOnly，
/// 页面脚本读不到）POST 网关的 `POST /api/session/login/kuku/complete`
/// （见 `run_embedded` 的等待循环与 `submit_kuku_login`）。
///
/// 前端已不提供网页登录入口（短信流程的隐藏窗口覆盖了同一页面），此函数
/// 作为防御性保留（`start` 命令仍可能被老版本调用）。
async fn start_kuku(app: &AppHandle, mode: &str, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    // 登录态由壳侧读登录窗口的 Cookie 存储交回（见 `submit_kuku_login`）——
    // 系统浏览器里壳读不到，登录完成网关等不到 Cookie。因此 external 模式
    // 直接拒绝，不静默退回内嵌（用户点了 external 却弹出内嵌窗口，是
    // 「按钮与行为对不上」）。
    if mode == "external" {
        return Err(
            "KukuAI 的登录依赖壳侧读取登录窗口的 Cookie，只支持内嵌窗口；\
             请用「内嵌窗口」发起，或改用「粘贴 Cookie」添加账号"
                .to_string(),
        );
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
            mode: mode.into(),
            provider: "kuku".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode.into()),
            edition: None,
            provider: Some("kuku".to_string()),
        },
    );

    let result = run_embedded(app, &LoginTarget::Local, "kuku", &auth_url, "登录 KukuAI 账号", &login_state, false, None, false).await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// OrcaTerm 网页登录：**官方 OAuth 授权页 + 微信扫码 + 后端换令牌**。
///
/// 窗口打开的是 `orcaterm.com/oauth/authorize?...&session_id=<uuid>` —— 实测该
/// 页面**直接 302 到微信二维码**（appid `wx56e5199ef872dc22`，OrcaTerm 自己的
/// 开放平台应用），用户扫完上游把浏览器重定向到
/// `orcaterm://oauth_callback?session_id=…`，壳侧把那一跳截下来交给后端换令牌
/// （见 `providers/orcaterm/login.rs` 的模块头，那里也记录了「为什么不走
/// Web 控制台的 `ot_session`」）。
///
/// 与 raccoon 同一形态（回调 URL → 后端换码 → 落账号）。回调是自定义协议
/// `orcaterm://oauth_callback`，必须由**我们自己的窗口**拦下，因此只支持
/// 内嵌窗口：系统浏览器里那一跳会被交给系统处理（装了官方 OrcaTerm 客户端
/// 时被它接走，没装则是一个错误页），网关永远等不到 `session_id`。
async fn start_orcaterm(app: &AppHandle, mode: &str, proxy: Option<Value>) -> Result<serde_json::Value, String> {
    if mode == "external" {
        return Err(
            "OrcaTerm 的回调是自定义协议（orcaterm://oauth_callback），只能由内嵌窗口接住；\
             请用「内嵌窗口」发起，或改用「粘贴 accessToken」/「导入桌面端登录态」添加账号"
                .to_string(),
        );
    }
    let started = start_provider_login("orcaterm", proxy).await?;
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
            mode: mode.into(),
            provider: "orcaterm".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode.into()),
            edition: None,
            provider: Some("orcaterm".to_string()),
        },
    );

    let result = run_embedded(
        app,
        &LoginTarget::Local,
        "orcaterm",
        &auth_url,
        "登录 OrcaTerm 账号",
        &login_state,
        false,
        None,
        false,
    )
    .await;
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// CatPaw 网页登录：**passport 登录页 + 上游回调打到网关自己的 loopback 端口**。
///
/// 与另两家的差别（见 `core::login::catpaw` 的模块头）：token 是**上游推给
/// 我们**的 —— 美团 passport 的 `login-callback` 页面把 `{token, state}` 表单
/// POST 到授权 URL 里给的 `redirect`，而那个地址就是本网关的
/// `127.0.0.1:<port>/api/session/login/catpaw-callback`。因此这里只需要
/// 「开窗口 → 轮询 /wait」，不需要壳侧做任何回调识别或转交。
///
/// `mode`：内嵌窗口与系统浏览器都支持（回调打回本机网关，与浏览器在哪无关），
/// 与 Qoder 同理；小浣熊那种「只有内嵌能收回调」的约束在这家不成立。
async fn start_catpaw(
    app: &AppHandle,
    mode: &str,
    proxy: Option<Value>,
) -> Result<serde_json::Value, String> {
    let started = start_provider_login("catpaw", proxy).await?;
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

    let use_external = mode == "external";
    let mode_id = if use_external { "external" } else { "embedded" };
    {
        let state = app.state::<crate::state::AppState>();
        let mut guard = state.login.lock().map_err(|_| "登录状态锁不可用")?;
        *guard = Some(ActiveLogin {
            state: login_state.clone(),
            edition: String::new(),
            mode: mode_id.into(),
            provider: "catpaw".to_string(),
            connection: None,
        });
    }
    emit_login_state(
        app,
        LoginState {
            active: true,
            mode: Some(mode_id.into()),
            edition: None,
            provider: Some("catpaw".to_string()),
        },
    );

    let result = if use_external {
        // "CatPaw 官方登录页" 是给超时文案用的：这家没有「国际版 / 国内版」这一级，
        // 传空串会得到「已完成登录，但等待超时」这种缺主语的句子。
        open_external(app, &LoginTarget::Local, &auth_url, "CatPaw 官方登录页", &login_state).await
    } else {
        // social_restore 传 false：与小浣熊同理，这项能力只属于 WorkBuddy 的登录页。
        run_embedded(app, &LoginTarget::Local, "catpaw", &auth_url, "登录 CatPaw 账号", &login_state, false, None, false).await
    };
    if result.as_ref().map(|value| value.get("ok").and_then(serde_json::Value::as_bool)) != Ok(Some(true)) {
        let _ = gateway::call("POST", "/api/session/login/cancel", Some(&json!({ "state": login_state }))).await;
    }
    clear_active_login(app, &login_state);
    result
}

/// 只结束本次登录，旧窗口的关闭事件不能清掉后来发起的登录。
fn clear_active_login(app: &AppHandle, expected_state: &str) {
    let state = app.state::<crate::state::AppState>();
    if let Ok(mut guard) = state.login.lock() {
        if guard.as_ref().is_some_and(|active| active.state == expected_state) {
            *guard = None;
            if let Ok(mut cancel_guard) = state.login_cancel.lock() {
                if cancel_guard.as_ref().is_some_and(|item| item.state == expected_state) {
                    *cancel_guard = None;
                }
            }
            emit_login_state(app, LoginState { active: false, mode: None, edition: None, provider: None });
        }
    };
}

fn login_is_current(app: &AppHandle, expected_state: &str) -> bool {
    current_login(app).is_some_and(|active| active.state == expected_state)
}

pub(super) fn login_is_current_for(app: &AppHandle, expected_state: &str, target: &LoginTarget) -> bool {
    current_login(app).is_some_and(|active| active.state == expected_state && target.matches_active(&active))
}

fn login_window_label(login_state: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("login-{:x}", Sha256::digest(login_state.as_bytes()))
}

/// 系统浏览器模式：浏览器与登录页共享登录态，完成后仍由后端轮询判定。
/// 用户关掉浏览器不影响等待（登录可能已完成）。
async fn open_external(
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
async fn run_embedded(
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

async fn run_embedded_with_proxy(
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
async fn submit_callback(target: &LoginTarget, login_state: &str, callback_url: &str) {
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

/// 库库登录窗口只访问官方百度域站点，不由插件 JSON 扩大捕获来源。
fn kuku_login_url(url: &url::Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| {
            let domain = host.trim_end_matches('.').to_ascii_lowercase();
            domain == "baidu.com" || domain.ends_with(".baidu.com")
        })
}

fn kuku_cookie_rank(name: &str, domain: &str) -> u8 {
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
fn kuku_cookie_snapshot(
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

fn kuku_cookie_header(cookies: &[tauri::webview::Cookie<'static>]) -> (String, bool) {
    let (header, bduss_key) = kuku_cookie_snapshot(cookies);
    (header, bduss_key.is_some())
}

/// 诊断只记候选域、路径和长度，不输出 Cookie 或 BDUSS 的任何片段。
fn kuku_log_bduss_candidates(cookies: &[tauri::webview::Cookie<'static>]) {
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
async fn submit_kuku_login(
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

#[cfg(test)]
mod trae_repro_tests {
    use super::*;

    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let ty = entry.file_type().unwrap();
            let to = dst.join(entry.file_name());
            if ty.is_dir() {
                copy_dir_all(&entry.path(), &to);
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn trae_managed_login_repro() {
        let home_dir = std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .expect("USERPROFILE missing");
        let src_plugins = home_dir.join(".agent2api").join("plugins");
        let src_trae = src_plugins.join("agent2api-wasm-trae").join("0.1.4-beta.1");
        assert!(src_trae.is_dir(), "missing installed trae plugin at {}", src_trae.display());

        let tmp_home = std::env::temp_dir().join(format!("a2a-trae-repro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_home);
        let _guard = TempDirGuard(tmp_home.clone());

        copy_dir_all(
            &src_trae,
            &tmp_home.join("plugins").join("agent2api-wasm-trae").join("0.1.4-beta.1"),
        );
        let raw_plugins: Value = serde_json::from_str(
            &std::fs::read_to_string(src_plugins.join("plugins.json")).unwrap(),
        )
        .unwrap();
        let packs: Vec<Value> = raw_plugins["packs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pack| pack["id"].as_str() == Some("agent2api-wasm-trae"))
            .cloned()
            .collect();
        assert_eq!(packs.len(), 1, "expected 1 trae pack in plugins.json");
        std::fs::write(
            tmp_home.join("plugins").join("plugins.json"),
            serde_json::to_string_pretty(&json!({ "packs": packs })).unwrap(),
        )
        .unwrap();

        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        assert_ne!(port, 3065);

        std::env::set_var("AGENT2API_PROXY_HOME", &tmp_home);
        std::env::set_var("AGENT2API_PROXY_PORT", port.to_string());
        std::env::set_var("AGENT2API_HOST", "127.0.0.1");

        let mut state = crate::server::ServerState::bootstrap(
            port,
            std::net::IpAddr::from([127, 0, 0, 1]),
        )
        .expect("bootstrap");
        crate::server::access::attach_db(state.db().cloned());
        state.local_panel = true;
        let server_handle = crate::server::start_managed(&state).expect("start_managed");
        let session = crate::server::access::local_session::issue().expect("issue local session");
        let token = session.access_token;

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let base = format!("http://127.0.0.1:{port}");

        let mut methods_ready = false;
        for i in 0..60 {
            let res = client
                .get(format!("{base}/api/session/login/methods?provider=trae&locale=zh-CN"))
                .header("x-panel-token", &token)
                .send()
                .await;
            if let Ok(resp) = res {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if i == 0 || status.is_success() {
                    println!("METHODS[{i}] status={status} body={text}");
                }
                if status.is_success() {
                    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if v["methods"].as_array().is_some_and(|a| !a.is_empty()) {
                        methods_ready = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(methods_ready, "trae login methods did not become ready in time");

        let start_resp = client
            .post(format!("{base}/api/session/login/start"))
            .header("x-panel-token", &token)
            .json(&json!({
                "provider": "trae",
                "methodIndex": 0,
                "inputs": { "variant": "solo" },
                "mode": "embedded",
                "locale": "zh-CN",
                "proxy": null
            }))
            .send()
            .await
            .expect("start request");
        let start_status = start_resp.status();
        let start_text = start_resp.text().await.unwrap_or_default();
        println!("START status={start_status} body={start_text}");

        if let Ok(start_json) = serde_json::from_str::<Value>(&start_text) {
            if let Some(flow) = start_json["state"].as_str().or_else(|| start_json["flow"].as_str()) {
                let mut auth_url: Option<String> = None;
                let mut last_inter = String::new();
                let mut last_wait = String::new();
                for i in 0..40 {
                    let ir = client
                        .get(format!("{base}/api/session/login/interaction?state={flow}"))
                        .header("x-panel-token", &token)
                        .send()
                        .await
                        .unwrap();
                    let is = ir.status();
                    let it = ir.text().await.unwrap_or_default();
                    if it != last_inter {
                        println!("INTER[{i}] status={is} body={it}");
                        last_inter = it.clone();
                    }
                    let wr = client
                        .get(format!("{base}/api/session/login/wait?state={flow}"))
                        .header("x-panel-token", &token)
                        .send()
                        .await
                        .unwrap();
                    let ws = wr.status();
                    let wt = wr.text().await.unwrap_or_default();
                    if wt != last_wait {
                        println!("WAIT[{i}] status={ws} body={wt}");
                        last_wait = wt.clone();
                    }
                    if let Ok(iv) = serde_json::from_str::<Value>(&it) {
                        if let Some(u) = iv["interaction"]["url"].as_str().filter(|s| !s.is_empty()) {
                            auth_url = Some(u.to_string());
                            break;
                        }
                        if iv["interaction"].is_null() && i > 5 {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }

                if let Some(u) = auth_url {
                    println!("AUTH_URL={u}");
                    if let Ok(parsed) = url::Url::parse(&u) {
                        let cb = parsed.query_pairs().find(|(k, _)| k == "auth_callback_url").map(|(_, v)| v.into_owned());
                        println!("CALLBACK_URL={cb:?}");
                        if let Some(cb_url) = cb {
                            let mut cb_parsed = url::Url::parse(&cb_url).unwrap();
                            cb_parsed.query_pairs_mut().append_pair("authCode", "smoke_test_code_123");
                            let cb_res = client.get(cb_parsed).send().await;
                            match cb_res {
                                Ok(r) => println!("CB_RESP status={} body={}", r.status(), r.text().await.unwrap_or_default()),
                                Err(e) => println!("CB_RESP err={e}"),
                            }
                            for j in 0..20 {
                                let ir = client
                                    .get(format!("{base}/api/session/login/interaction?state={flow}"))
                                    .header("x-panel-token", &token)
                                    .send()
                                    .await
                                    .unwrap();
                                println!("POST_CB INTER[{j}] status={} body={}", ir.status(), ir.text().await.unwrap_or_default());
                                let wr = client
                                    .get(format!("{base}/api/session/login/wait?state={flow}"))
                                    .header("x-panel-token", &token)
                                    .send()
                                    .await
                                    .unwrap();
                                let ws = wr.status();
                                let wt = wr.text().await.unwrap_or_default();
                                println!("POST_CB WAIT[{j}] status={ws} body={wt}");
                                let wv: Value = serde_json::from_str(&wt).unwrap_or(Value::Null);
                                if wv["done"].as_bool() == Some(true) || !ws.is_success() {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            }
                        }
                    }
                }
            }
        }

        if let Ok(logs_resp) = client
            .get(format!("{base}/api/logs?limit=100"))
            .header("x-panel-token", &token)
            .send()
            .await
        {
            println!("SERVER_LOGS: {}", logs_resp.text().await.unwrap_or_default());
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        server_handle.request_shutdown_until(deadline);
        let _ = server_handle.wait_shutdown().await;
    }

    #[test]
    fn task_gone_ignores_remote_session_expiry() {
        assert!(task_gone("登录任务不存在或已过期"));
        assert!(task_gone("登录已过期，请重新发起"));
        assert!(!task_gone("远端登录已过期，请重新登录"));
        assert!(!task_gone("需要登录远端服务器"));
        assert!(!task_gone("服务器已切换，请重新操作"));
    }

    #[test]
    fn dynamic_navigation_detects_local_callbacks_and_loopback_pages() {
        let auth = url::Url::parse(
            "https://www.trae.cn/login?auth_callback_url=http%3A%2F%2F127.0.0.1%3A54321%2Fauthorize",
        )
        .unwrap();
        let policy = DynamicNavigation::new("trae", &auth, &json!({ "allowedHosts": ["trae.cn"] })).unwrap();
        assert!(policy.has_local_callback());
        assert!(!policy.matches_loopback_page(&auth));
        let callback = url::Url::parse("http://127.0.0.1:54321/authorize?code=abc").unwrap();
        assert!(policy.is_callback(&callback));

        let device_auth = url::Url::parse("https://github.com/login/device").unwrap();
        let device_policy =
            DynamicNavigation::new("copilot", &device_auth, &json!({ "allowedHosts": ["github.com"] })).unwrap();
        assert!(!device_policy.has_local_callback());

        let loopback_auth = url::Url::parse("http://127.0.0.1:45678/login").unwrap();
        let loopback_policy = DynamicNavigation::new(
            "astudio",
            &loopback_auth,
            &json!({ "allowedHosts": ["127.0.0.1:45678"] }),
        )
        .unwrap();
        assert!(loopback_policy.matches_loopback_page(&loopback_auth));
    }

    #[test]
    fn kuku_cookie_snapshot_resolves_multi_subdomain_cookies() {
        let mk = |name: &'static str, value: &'static str, domain: &'static str| {
            tauri::webview::Cookie::build((name, value)).domain(domain).path("/").build()
        };
        let cookies = vec![
            mk("PANPSC", "passport_panpsc", "passport.baidu.com"),
            mk("PANPSC", "kuku_panpsc", "kuku.baidu.com"),
            mk("STOKEN", "passport_stoken", "passport.baidu.com"),
            mk("STOKEN", "root_stoken", ".baidu.com"),
            mk("STOKEN", "genflow_stoken", "kuku.baidu.com"),
            mk("PTOKEN", "root_ptoken", ".baidu.com"),
            mk("PTOKEN", "passport_ptoken", "passport.baidu.com"),
            mk("BAIDUID", "passport_baiduid", "passport.baidu.com"),
            mk("BAIDUID", "root_baiduid", ".baidu.com"),
            mk("BDUSS", "bduss_1234567890", ".baidu.com"),
            mk("BDUSS_BFESS", "bfess_1234567890", ".baidu.com"),
            mk("PSTM", "invalid space", "kuku.baidu.com"),
            tauri::webview::Cookie::build(("STOKEN", "subpath_stoken"))
                .domain("kuku.baidu.com")
                .path("/v2")
                .build(),
        ];

        let (header, bduss_key) = kuku_cookie_snapshot(&cookies);
        assert_eq!(
            bduss_key,
            Some(("bduss_1234567890".to_string(), "bfess_1234567890".to_string()))
        );
        assert_eq!(
            header,
            "BAIDUID=root_baiduid; BDUSS=bduss_1234567890; BDUSS_BFESS=bfess_1234567890; PANPSC=kuku_panpsc; PTOKEN=passport_ptoken; STOKEN=genflow_stoken"
        );
        assert!(kuku_login_url(&url::Url::parse("https://kuku.baidu.com/auth/callback").unwrap()));
        assert!(kuku_login_url(&url::Url::parse("https://wk.baidu.com/").unwrap()));
        assert!(!kuku_login_url(&url::Url::parse("https://evilbaidu.com/").unwrap()));
    }
}
