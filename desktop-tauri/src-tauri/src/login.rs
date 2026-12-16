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


use std::time::Duration;

mod dynamic;
mod embedded;
mod kuku;
mod managed_wait;
pub(crate) mod managed_window;
mod policy;
mod providers;
mod result;
mod state;
mod target;
#[cfg(test)]
mod tests;

pub(crate) use target::LoginTarget;

pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const POLL_INTERVAL: Duration = Duration::from_secs(2);

pub use embedded::open_in_browser;
pub(crate) use embedded::{read_window_cookies, run_cookie_login, run_cookie_login_with_proxy};
pub use kuku::{start_kuku_sms, submit_kuku_sms_code};
pub(crate) use providers::start_provider_login;
#[allow(unused_imports)]
pub use providers::{start, start_autoclaw_oauth, start_with_options};
pub(crate) use state::abort_active_for_session_change;
pub use state::{cancel, current_login, LoginState};

use dynamic::{is_loopback_host, run_dynamic_login, DynamicNavigation};
#[allow(unused_imports)]
use embedded::{open_external, run_embedded, run_embedded_with_proxy};
use kuku::{kuku_cookie_header, kuku_cookie_snapshot, kuku_log_bduss_candidates, kuku_login_url, kuku_sms_script, submit_kuku_login};
#[allow(unused_imports)]
use policy::{host_allowed, is_login_callback, normalize_provider, social_restore_script};
use state::{
    clear_active_login, emit_login_progress, emit_login_progress_detail,
    emit_login_state, login_is_current, login_is_current_for, login_window_label, poll_once,
    task_gone, PollOutcome,
};
