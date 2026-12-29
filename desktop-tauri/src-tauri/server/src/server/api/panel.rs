//! 管理面板的注册 / 登录 / 刷新 / 登出（`/api/panel/*`）。
//!
//! ── 面板认证模型（双令牌，照 OmniProxy 的语义）────────────────
//! 账号密码是「人」的凭证，API Key 是「程序」的凭证，各管一层：
//!   · 登录成功签发双令牌 —— access（2 小时，path=/）+ refresh
//!     （30 天，path=/api/panel）；`/api/*` 由 `http::require_api_key`
//!     认 access 会话或 API Key；
//!   · access 过期后前端调 `POST /api/panel/refresh` 静默换新
//!     （轮换：旧 refresh 作废、新 refresh 同会话链；重放旧 refresh
//!     会被检测为泄露并整链作废）；
//!   · 首次部署（没有任何管理员）时登录页走注册模式：
//!     `POST /api/panel/setup` 创建管理员并直接登录。
//!
//! ── 防爆破 ──────────────────────────────────────────────────
//! 同一来源连续失败 5 次锁 5 分钟（按 IP，不是全局 —— 全局锁会把
//! 「攻击者锁死管理员」变成一种攻击）。登录端点挂 public 组：调用方
//! 还没有任何凭证，安全性由锁定与 bcrypt 的校验成本承担。

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header::SET_COOKIE, HeaderMap};
use axum::response::Response;
use std::net::SocketAddr;

use crate::server::access;
use crate::server::altcha;
use crate::server::config;
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

fn body_str<'a>(payload: &'a serde_json::Value, field: &str) -> String {
    payload
        .get(field)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 验证失败不计入密码失败次数；校验方式只由服务端配置决定。
async fn check_captcha(payload: &serde_json::Value, local_panel: bool) -> Result<(), Response> {
    crate::server::panel_captcha::verify(payload, local_panel).await
        .map_err(|(status, message)| errors::management_error(status, message))
}

/// `GET /api/panel/captcha` —— 签发一道 ALTCHA challenge（登录页加载时领）。
///
/// 挂 public：领题时用户还没有任何凭证。响应是**裸 challenge JSON**
/// （不带管理 API 的 success/data 信封）—— 官方 widget 直接读顶层字段，
/// 包了信封它就解析失败（altcha-lib 的 challengeHandler 同样发裸对象）。
/// 开关关闭时回 400 —— 前端据此隐藏验证行。
pub async fn captcha_challenge(State(state): State<ServerState>) -> Response {
    let config = config::current();
    if config::captcha::CaptchaSettings::from_config(&config).provider != "altcha" {
        return errors::management_error(409, "当前使用 Turnstile，请刷新登录页后完成验证");
    }
    match altcha::challenge(state.local_panel) {
        Some(challenge) => crate::server::http::raw_json(challenge),
        None => errors::management_error(400, "机器人校验未启用"),
    }
}

/// 客户端要求「令牌进响应体」的请求头（值固定 `body`）。服务端不做任何
/// 来源/环境猜测：标记由前端在传输探测（`cookie_probe`）失败后显式给出。
const TOKEN_BODY_MODE: &str = "x-panel-auth-mode";

/// 最近一次发出的探针（值 + 时刻）——服务器端自持的判据。
///
/// ── 为什么前端配合还不够 ────────────────────────────────────
/// 实测（2026-09-29 两轮）：这个中转对 Set-Cookie / 自定义请求头 / URL
/// 参数的态度无法从服务器侧观测，且浏览器里长期留着早前轮次写下的 90 天
/// 旧探针 —— 页面版本旧、标记被剥、query 被剥，任何一种都会让「前端说了
/// 算」的判定失真。把判据收回服务器：登录 / 刷新时收到的探针 cookie 必须
/// **等于最近发出的那个值且足够新**，才证明「这条通道此刻真的能往返」；
/// 其余一切情况（缺席、旧值、对不上）一律令牌进响应体 —— 宁可多给，不可
/// 错判。直连环境的时序（登录页加载 → 几秒内登录）天然命中；探针超过
/// 窗口后令牌也会进响应体，功能无损（客户端两边都认）。
///
/// ── 为什么是一枚 ───────────────────────────────────────────
/// 探针要预测的是「登录那趟响应的 cookie 能不能存下」，而登录响应现在只发
/// **一条** `Set-Cookie`（会话 cookie 一枚装两段，见 `access::ACCESS_COOKIE`）。
/// 从前种两枚是因为登录发两条 —— 只种一枚的单条探针会被中转原样透传、判成
/// 「通道完好」，而两条却被拼成一条，于是探针通过、会话死循环。判据的形状
/// 必须和被预测的对象一致：现在两边都是一条。
static LAST_ISSUED_PROBE: std::sync::OnceLock<
    std::sync::Mutex<Option<(String, std::time::Instant)>>,
> = std::sync::OnceLock::new();
const PROBE_FRESH_WINDOW: std::time::Duration = std::time::Duration::from_secs(30 * 60);

fn remember_issued_probe(value: &str) {
    let Ok(mut slot) = LAST_ISSUED_PROBE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
    else {
        return;
    };
    *slot = Some((value.to_string(), std::time::Instant::now()));
}

/// 收到的探针 cookie 是否「当前有效」：在场、等于最近发出的那个值、且在窗口内。
/// 同名多条（罐里有陈值）时按「期望值在不在其中」判，不看第一条 ——
/// 与 `access::cookie_values` 的全量口径一致。
fn probe_is_currently_valid(received: &[String]) -> bool {
    let Ok(slot) = LAST_ISSUED_PROBE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
    else {
        return false;
    };
    match &*slot {
        Some((expected, at)) if at.elapsed() < PROBE_FRESH_WINDOW => received.contains(expected),
        _ => false,
    }
}

fn tokens_in_body(
    headers: &HeaderMap,
    query: &std::collections::HashMap<String, String>,
) -> bool {
    // 显式标记（前端探测到 cookie 走不通后自己要求的），走**两条通道**：
    // 自定义请求头 + URL 参数 —— 有的中转剥自定义请求头，query 剥不掉
    // （登录请求能到服务器，它的 query 就完整）。
    let header_marked = headers
        .get(TOKEN_BODY_MODE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("body"));
    let query_marked = query
        .get("auth-mode")
        .map(|value| value.eq_ignore_ascii_case("body"))
        .unwrap_or(false);
    if header_marked || query_marked {
        return true;
    }
    // 探针 cookie 必须是「本服务刚发的那把值」（见 `probe_is_currently_valid`
    // 的说明）才算 cookie 通道可用 —— 缺席、旧值（早前轮次 / 同宿主其它端口
    // 写下的）、对不上，一律令牌进响应体。这是服务器端自持的判据，
    // 不依赖任何前端标记穿过中转，也不被同宿主旧探针骗过。
    !probe_is_currently_valid(&access::cookie_values(headers, access::PROBE_COOKIE))
}

/// 判定依据的可读形态（登录日志用）：标记走了哪条通道。
fn marker_source(headers: &HeaderMap, query: &std::collections::HashMap<String, String>) -> &'static str {
    if headers
        .get(TOKEN_BODY_MODE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("body"))
    {
        "头"
    } else if query
        .get("auth-mode")
        .map(|value| value.eq_ignore_ascii_case("body"))
        .unwrap_or(false)
    {
        "参数"
    } else {
        "无"
    }
}

/// 探针 cookie 的上行情况（登录日志用）：`一枚在` / `都没有`。
///
/// 这一列出现的意义是把「为什么这次令牌进了响应体」写在同一行里，不必再去翻
/// 探针端点的响应。从前这里是三态（`两条都在` / `只有一条` / `都没有`），
/// 「只有一条」是合并型中转的指纹；登录响应改成只发一条会话 cookie 之后，
/// 探针也只发一枚，"缺一条"这个形状不再存在 —— 要测的变成「这一条能不能往返」。
fn probe_shape(headers: &HeaderMap) -> &'static str {
    if access::cookie_values(headers, access::PROBE_COOKIE).is_empty() {
        "都没有"
    } else {
        "一枚在"
    }
}

/// `ANY /api/panel/cookie-probe` —— 会话传输探测（登录页加载时连打两发）。
///
/// 挂 public：探测发生在登录之前。第一发**没有**探针 cookie：种**一枚** 90 天
/// 寿命的探针 cookie（`PROBE_COOKIE`，与登录响应的那条 `Set-Cookie` 同形）并回
/// `roundtrip:false`；第二发浏览器若存得下、发得回且值对得上，服务端回
/// `roundtrip:true` —— 本环境的 cookie 传输完好，登录响应不需要令牌进 body。
/// 第二发仍 `false`（中转剥 Set-Cookie / 浏览器拒存第三方 cookie / 隐私模式）＝
/// cookie 走不通，前端才带 `x-panel-auth-mode: body` 登录。测的是环境的真实传输，
/// 不猜代理行为：哪天中转把 cookie 修好了，直连形态自动回归。
pub async fn cookie_probe(
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    // ── 值比对：带回的必须是**刚发的那把值** ───────────────────
    // cookie 按主机算、不分端口（RFC 6265）——fnOS 网页（:5666）与面板
    // 直连（:3065）共用同一份 cookie 罐：用户先直连过一次，浏览器里就
    // 存下了一份长效探针；从 :5666 的中转进来时这份**旧探针**照样会上行
    // （2026-10-13 实测：dev 上带回来的正是生产那把出现 63 次的僵尸）。
    // 只判「有没有」会被它骗过（实测 2026-09-29：探针 cookie 在场、通道
    // 实际不通、弹回登录页）。所以第二发必须带 `expect=`，服务器比对值。
    let received = access::cookie_values(&headers, access::PROBE_COOKIE);
    if let Some(expected) = non_empty(query.get("expect")) {
        let roundtrip = received.iter().any(|value| value == &expected);
        // 不再补发：补发会洗掉浏览器里那份旧 cookie，干扰下一轮判断
        return ok_json(serde_json::json!({ "roundtrip": roundtrip }));
    }
    // 第一发（无 expect）：发一枚新探针，值随响应体带回（匿名随机串，
    // 无会话语义；HttpOnly 本体 JS 读不到，走 body 才比对得了）
    let first = access::random_hex(16);
    // 长效（90 天）：它发下去之后是「这台浏览器的 cookie 通道完好」的持续标志
    // —— 直连环境的登录 / 刷新请求恒带着它，响应体与旧版逐字一致（见 `tokens_in_body`）。
    let cookie = format!(
        "{}={first}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
        access::PROBE_COOKIE,
        90 * 24 * 3600
    );
    remember_issued_probe(&first);
    let mut response = ok_json(serde_json::json!({
        "roundtrip": false,
        "token": first,
    }));
    if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

fn non_empty(value: Option<&String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn issue_response(session: access::IssuedSession, tokens_in_body: bool) -> Response {
    // 令牌进不进响应体由客户端的显式标记决定（见 `tokens_in_body`）：
    // 带 `x-panel-auth-mode: body` 的是「探测到 cookie 走不通」的环境
    // （fnOS docker 管理页这类宿主中转入口），前端把 body 里的令牌存
    // localStorage、后续请求走 `x-panel-token` 头（见 access::session_valid
    // 的说明与 web_shim 的 PANEL_AUTH 段）；不带标记的直连环境与旧版
    // 逐字节一致 —— 令牌只在 HttpOnly cookie 里，JS 读不到。带标记的
    // 环境令牌因此 JS 可读：面板是同源可信代码，用可用性换掉的那部分
    // XSS 面只在「cookie 本来就不可用」的世界里发生。
    let mut payload = serde_json::json!({ "loggedIn": true });
    // 剩余寿命**恒定下发**（两种通道都发）：它不是凭据，cookie 模式下让页面
    // 知道「什么时候该主动续期」同样有用 —— 直连环境一样会撞上每 2 小时一次的
    // access 过期，只是以前只能等 401 才发现（见 `IssuedSession::expires_in`）。
    payload["expiresIn"] = session.expires_in.into();
    if tokens_in_body {
        payload["accessToken"] = session.access_token.into();
        payload["refreshToken"] = session.refresh_token.into();
    }
    let mut response = ok_json(payload);
    // **只发一条** `Set-Cookie`（一枚装 access+refresh）：合并型中转会把多条
    // 拼成一条，属性降级成名为 `path|domain|max-age|…` 的 cookie，新会话存不进
    // 罐子 —— 那正是「经中转开面板每次都要重登」的成因。一条没有可拼的对象。
    if let Ok(value) = axum::http::HeaderValue::from_str(&session.session_cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

/// `GET /api/panel/status` —— 登录页用它决定显示「注册」还是「登录」。
///
/// 挂 public：打开登录页时用户还没有任何凭证。
pub async fn panel_status(State(state): State<ServerState>) -> Response {
    let config = config::current();
    let mut payload = config::captcha::CaptchaSettings::from_config(&config)
        .public_json(config.captcha_enabled(state.local_panel));
    payload["registered"] = serde_json::json!(access::admin_registered());
    payload["version"] = serde_json::json!(crate::server::core::update::CURRENT_VERSION);
    let min_client = crate::server::core::update::min_desktop_client_version();
    if !min_client.is_empty() {
        payload["minDesktopClientVersion"] = serde_json::json!(min_client);
    }
    payload["oauth"] = crate::server::core::panel_oauth::PanelOauthSettings::from_raw(config.raw())
        .public_status_json();
    let mut response = ok_json(payload);
    response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    response
}

/// `POST /api/panel/setup` —— 首次注册管理员（只在无人注册时成功）。
///
/// 密码要求：至少 8 位。bcrypt 哈希只落库（`kv` 的 `panelAdmin`），明文
/// 不留痕。注册成功直接签发会话 —— 用户注册完就进面板，不再输一次。
pub async fn panel_setup(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Bytes,
) -> Response {
    if access::admin_registered() {
        return management_error(409, "管理员账号已存在，无需重复注册");
    }
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    if let Err(response) = check_captcha(&payload, state.local_panel).await {
        return response;
    }
    let username = body_str(&payload, "username");
    let password = payload
        .get("password")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if username.is_empty() || username.len() > 64 {
        return management_error(400, "请填写管理员账号（64 字符以内）");
    }
    if password.len() < 8 {
        return management_error(400, "密码至少 8 位");
    }
    let hash = match access::hash_password(password) {
        Ok(hash) => hash,
        Err(error) => {
            logging::log("[Security]", &format!("❌ 管理员注册失败：{error}"));
            return management_error(500, "密码加密失败，请重试");
        }
    };
    match access::setup_admin(&username, &hash) {
        Ok(true) => {
            let client_ip = crate::server::trusted_proxies::resolve_client_ip(addr, &headers);
            logging::log(
                "[Security]",
                &format!("✅ 管理员「{username}」注册完成（{client_ip}）"),
            );
            issue_response(access::IssuedSession::new_session(), tokens_in_body(&headers, &query))
        }
        Ok(false) => management_error(409, "管理员账号已存在，无需重复注册"),
        Err(reason) => {
            logging::log("[Security]", &format!("❌ 管理员注册失败：{reason}"));
            management_error(500, &reason)
        }
    }
}

/// `POST /api/panel/login` —— 账号密码换双令牌。
pub async fn panel_login(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Bytes,
) -> Response {
    if !access::admin_registered() {
        return management_error(400, "尚未注册管理员账号：请先在登录页完成首次注册");
    }
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    let username = body_str(&payload, "username");
    let client_ip = crate::server::trusted_proxies::resolve_client_ip(addr, &headers);
    let ip_text = client_ip.to_string();
    if let Some(blocked) = access::ip_blacklist::check_blocked(client_ip, false) {
        let message = access::ip_blacklist::format_blocked_message(&blocked);
        logging::log("[Security]", &format!("❌ 面板登录已拦截（{client_ip}）：{message}"));
        crate::server::core::notifications::notify_login_failure(
            "账号密码",
            &username,
            &ip_text,
            &message,
        );
        return crate::server::http::panel_ip_blocked_response(&blocked, &message);
    }
    if let Err(response) = check_captcha(&payload, state.local_panel).await {
        return response;
    }
    let password = payload
        .get("password")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");

    if !access::verify_login(&username, password) {
        let outcome = access::record_login_failure(client_ip);
        logging::log("[Security]", &format!("❌ 面板登录失败（{client_ip}）"));
        let reason = match outcome {
            access::ip_blacklist::FailureOutcome::Banned { duration_minutes, strikes } => {
                logging::log(
                    "[Security]",
                    &format!("🚫 IP {client_ip} 连续登录失败触发自动封禁（{duration_minutes} 分钟，第 {strikes} 次）"),
                );
                format!("账号或密码不正确（已触发自动封禁 {duration_minutes} 分钟）")
            }
            _ => "账号或密码不正确".to_string(),
        };
        crate::server::core::notifications::notify_login_failure(
            "账号密码",
            &username,
            &ip_text,
            &reason,
        );
        return management_error(401, "账号或密码不正确");
    }
    access::clear_login_failures(client_ip);
    crate::server::core::notifications::notify_login_success("账号密码", &username, &ip_text);
    // 判定依据跟着日志走：中转环境下「令牌到底走没走响应体」是排查
    // 「登录成功却被弹回登录页」的第一个分叉点 —— 标记头有没有穿过来、
    // 两枚探针各回来了几条，一眼定位是中转剥头还是拼 cookie。
    let body_mode = tokens_in_body(&headers, &query);
    let session = access::IssuedSession::new_session();
    // 指纹是这条日志的全部意义：下一个请求的「面板会话无效」行会打印它**收到的**
    // access cookie 指纹，两行一比对就知道是"新 cookie 没存上"还是"存上了但
    // 服务端不认"——只看 cookie 名单分不出这两种（它们都显示"带 access cookie"）。
    logging::log(
        "[Security]",
        &format!(
            "✅ 面板登录成功（{client_ip}）令牌进响应体={} 标记={} 探针={} 本次会话指纹={}",
            body_mode,
            marker_source(&headers, &query),
            probe_shape(&headers),
            access::access_fingerprint(&session),
        ),
    );
    issue_response(session, body_mode)
}

/// `POST /api/panel/change-password` —— 修改管理员密码（设置页「账户」）。
///
/// body：`{oldPassword, newPassword}`。要求旧密码（不能只凭一条已登录会话改密码：
/// 会话令牌可能已经泄露）；成功后撤销**其他**会话链，当前这条保留（见
/// `access::change_password`）。
///
/// 挂 protected：调用方必须已登录 —— 这条端点的语义是「已登录的人改自己的密码」，
/// 不承担「忘记密码时重置」的职责（那是删库重注册，见 docs 的重置说明）。
pub async fn panel_change_password(headers: HeaderMap, body: Bytes) -> Response {
    if !access::admin_registered() {
        return management_error(400, "尚未注册管理员账号");
    }
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    let old_password = body_str(&payload, "oldPassword");
    let new_password = body_str(&payload, "newPassword");
    if old_password.is_empty() {
        return management_error(400, "请输入当前密码");
    }
    if new_password.len() < 8 {
        return management_error(400, "新密码至少 8 位");
    }
    if new_password == old_password {
        return management_error(400, "新密码不能与当前密码相同");
    }
    let hash = match access::hash_password(&new_password) {
        Ok(hash) => hash,
        Err(error) => {
            logging::log("[Security]", &format!("❌ 修改密码失败：{error}"));
            return management_error(500, "密码加密失败，请重试");
        }
    };
    match access::change_password(&headers, &old_password, &hash) {
        Ok(true) => {
            logging::log("[Security]", "✅ 面板管理员密码已修改（其他会话已撤销）");
            ok_json(serde_json::json!({ "changed": true }))
        }
        Ok(false) => management_error(400, "当前密码不正确"),
        Err(reason) => {
            logging::log("[Security]", &format!("❌ 修改密码失败：{reason}"));
            management_error(500, &reason)
        }
    }
}

/// `POST /api/panel/change-username` —— 修改管理员账号（设置页「账户」）。
///
/// body：`{currentPassword, newUsername}`。要求当前密码校验；成功后撤销其他会话链，
/// 当前这条会话保留。
pub async fn panel_change_username(headers: HeaderMap, body: Bytes) -> Response {
    if !access::admin_registered() {
        return management_error(400, "尚未注册管理员账号");
    }
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    let current_password = payload
        .get("currentPassword")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let new_username = body_str(&payload, "newUsername");
    if current_password.is_empty() {
        return management_error(400, "请输入当前密码");
    }
    if new_username.is_empty() || new_username.chars().count() > 64 {
        return management_error(400, "请填写新管理员账号（64 字符以内）");
    }
    if access::admin_username().as_deref() == Some(new_username.as_str()) {
        return management_error(400, "新账号不能与当前账号相同");
    }
    match access::change_username(&headers, current_password, &new_username) {
        Ok(true) => {
            logging::log(
                "[Security]",
                &format!("✅ 面板管理员账号已修改为「{new_username}」（其他会话已撤销）"),
            );
            ok_json(serde_json::json!({ "changed": true, "username": new_username }))
        }
        Ok(false) => management_error(400, "当前密码不正确"),
        Err(reason) => {
            logging::log("[Security]", &format!("❌ 修改管理员账号失败：{reason}"));
            management_error(500, &reason)
        }
    }
}

fn optional_client_ip(headers: &HeaderMap, extensions: &axum::http::Extensions) -> Option<std::net::IpAddr> {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| crate::server::trusted_proxies::resolve_client_ip(*addr, headers))
}

/// `GET /api/panel/ip-blacklist` —— 读取 IP 防爆破配置与当前封禁列表。
pub async fn panel_ip_blacklist_get(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> Response {
    let client_ip = optional_client_ip(&headers, &extensions);
    ok_json(access::ip_blacklist::snapshot(client_ip))
}

/// `PUT /api/panel/ip-blacklist/settings` —— 更新 IP 防爆破配置。
pub async fn panel_ip_blacklist_settings_put(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    match access::ip_blacklist::update_settings(&payload) {
        Ok(settings) => {
            logging::log(
                "[Security]",
                &format!(
                    "✅ 已更新 IP 防爆破配置：启用={} 阈值={}次 基础={}分钟 递增={} 范围={:?} 豁免回环={}",
                    settings.enabled,
                    settings.max_failures,
                    settings.ban_minutes,
                    settings.progressive,
                    settings.scope,
                    settings.exempt_loopback,
                ),
            );
            let client_ip = optional_client_ip(&headers, &extensions);
            ok_json(access::ip_blacklist::snapshot(client_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-blacklist/ban` —— 手动封禁指定 IP。
pub async fn panel_ip_blacklist_ban(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    let ip = body_str(&payload, "ip");
    let duration_minutes = payload
        .get("durationMinutes")
        .and_then(serde_json::Value::as_u64);
    let reason = payload
        .get("reason")
        .and_then(serde_json::Value::as_str);
    let requester_ip = optional_client_ip(&headers, &extensions);
    match access::ip_blacklist::ban_ip(&ip, duration_minutes, reason, requester_ip) {
        Ok(entry) => {
            logging::log(
                "[Security]",
                &format!("🚫 已手动封禁 IP {}（原因：{}）", entry.ip, entry.reason),
            );
            ok_json(access::ip_blacklist::snapshot(requester_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-blacklist/unban` —— 解除指定 IP 的封禁。
pub async fn panel_ip_blacklist_unban(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = parse_body(&body).unwrap_or(serde_json::Value::Null);
    let ip = body_str(&payload, "ip");
    match access::ip_blacklist::unban_ip(&ip) {
        Ok(removed) => {
            if removed {
                logging::log("[Security]", &format!("✅ 已解除 IP {} 封禁", ip.trim()));
            }
            let client_ip = optional_client_ip(&headers, &extensions);
            ok_json(access::ip_blacklist::snapshot(client_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-blacklist/clear` —— 清空全部 IP 封禁记录。
pub async fn panel_ip_blacklist_clear(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> Response {
    let cleared = access::ip_blacklist::clear_all();
    logging::log("[Security]", &format!("✅ 已清空 IP 黑名单（共 {cleared} 条）"));
    let client_ip = optional_client_ip(&headers, &extensions);
    ok_json(access::ip_blacklist::snapshot(client_ip))
}

/// `GET /api/panel/api-key-management` —— 读取 API Key 访问普通管理接口的策略。
pub async fn panel_api_key_management_get() -> Response {
    ok_json(serde_json::json!({
        "allowApiKeyManagement": crate::server::config::allow_api_key_management(),
        "envOverride": crate::server::config::allow_api_key_management_env_override(),
    }))
}

/// `PUT /api/panel/api-key-management` —— 更新 API Key 访问普通管理接口的策略（需管理员会话）。
pub async fn panel_api_key_management_put(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, &error.message),
    };
    let Some(enabled) = payload
        .get("allowApiKeyManagement")
        .and_then(serde_json::Value::as_bool)
    else {
        return management_error(400, "allowApiKeyManagement 必须是 true 或 false");
    };
    crate::server::config::set_allow_api_key_management(enabled);
    logging::log(
        "[Security]",
        if enabled {
            "✅ 已允许不受限 API Key 访问普通管理接口（高危安全设置仍需管理员会话）"
        } else {
            "✅ 已关闭 API Key 访问管理接口（管理面仅允许管理员会话）"
        },
    );
    ok_json(serde_json::json!({
        "allowApiKeyManagement": crate::server::config::allow_api_key_management(),
        "envOverride": crate::server::config::allow_api_key_management_env_override(),
    }))
}

/// `GET /api/panel/ip-whitelist` —— 读取全局 IP 白名单配置与规则。
pub async fn panel_ip_whitelist_get(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> Response {
    let client_ip = optional_client_ip(&headers, &extensions);
    ok_json(access::ip_whitelist::snapshot(client_ip))
}

/// `PUT /api/panel/ip-whitelist/settings` —— 更新全局 IP 白名单设置（含防自锁校验）。
pub async fn panel_ip_whitelist_settings_put(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, &error.message),
    };
    let requester_ip = optional_client_ip(&headers, &extensions);
    let is_local_session = access::local_session_valid(&headers);
    match access::ip_whitelist::update_settings(&payload, requester_ip, is_local_session) {
        Ok(snapshot) => {
            logging::log(
                "[Security]",
                &format!(
                    "✅ 已更新 IP 白名单设置：启用={} 范围={} 豁免回环={}",
                    snapshot["settings"]["enabled"].as_bool().unwrap_or(false),
                    snapshot["settings"]["scope"].as_str().unwrap_or("all"),
                    snapshot["settings"]["exemptLoopback"].as_bool().unwrap_or(true),
                ),
            );
            ok_json(snapshot)
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-whitelist/add` —— 添加一条 IP / CIDR 白名单规则。
pub async fn panel_ip_whitelist_add(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, &error.message),
    };
    let cidr = body_str(&payload, "cidr");
    let note = payload.get("note").and_then(serde_json::Value::as_str);
    match access::ip_whitelist::add_entry(&cidr, note) {
        Ok(entry) => {
            logging::log("[Security]", &format!("✅ 已添加 IP 白名单规则：{}", entry.cidr));
            let client_ip = optional_client_ip(&headers, &extensions);
            ok_json(access::ip_whitelist::snapshot(client_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-whitelist/remove` —— 删除一条 IP / CIDR 白名单规则（含防自锁校验）。
pub async fn panel_ip_whitelist_remove(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    body: Bytes,
) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, &error.message),
    };
    let cidr = body_str(&payload, "cidr");
    let requester_ip = optional_client_ip(&headers, &extensions);
    let is_local_session = access::local_session_valid(&headers);
    match access::ip_whitelist::remove_entry(&cidr, requester_ip, is_local_session) {
        Ok(removed) => {
            if removed {
                logging::log("[Security]", &format!("✅ 已移除 IP 白名单规则：{}", cidr.trim()));
            }
            ok_json(access::ip_whitelist::snapshot(requester_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `POST /api/panel/ip-whitelist/clear` —— 清空全部手动添加的 IP 白名单规则（含防自锁校验）。
pub async fn panel_ip_whitelist_clear(
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> Response {
    let requester_ip = optional_client_ip(&headers, &extensions);
    let is_local_session = access::local_session_valid(&headers);
    match access::ip_whitelist::clear_all(requester_ip, is_local_session) {
        Ok(cleared) => {
            logging::log("[Security]", &format!("✅ 已清空 IP 白名单规则（共 {cleared} 条）"));
            ok_json(access::ip_whitelist::snapshot(requester_ip))
        }
        Err(message) => management_error(400, &message),
    }
}

/// `GET /api/panel/safe-entry` —— 读取管理面板登录安全入口配置。
pub async fn panel_safe_entry_get() -> Response {
    ok_json(access::safe_entry::snapshot())
}

/// `PUT /api/panel/safe-entry` —— 更新管理面板登录安全入口配置（响应自动下发新通行 Cookie 防自锁）。
pub async fn panel_safe_entry_put(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return management_error(400, &error.message),
    };
    match access::safe_entry::update(&payload) {
        Ok((snapshot, set_cookie)) => {
            let enabled = snapshot["effectiveEnabled"].as_bool().unwrap_or(false);
            logging::log(
                "[Security]",
                if enabled {
                    "✅ 已更新管理面板登录安全入口（旧入口通行凭证已失效）"
                } else {
                    "✅ 已关闭管理面板登录安全入口"
                },
            );
            let mut response = ok_json(snapshot);
            if let Some(cookie) = set_cookie {
                if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
                    response.headers_mut().append(SET_COOKIE, value);
                }
            }
            response
        }
        Err(message) => management_error(400, &message),
    }
}

/// `GET /api/panel/account` —— 当前管理员信息（设置页「账户」）。
///
/// 只回用户名与「是否由环境变量播种」这类展示信息，**绝不回哈希**。
pub async fn panel_account() -> Response {
    let Some(username) = access::admin_username() else {
        return ok_json(serde_json::json!({ "registered": false }));
    };
    ok_json(serde_json::json!({
        "registered": true,
        "username": username,
        // 环境变量只在首次播种时参与；库里有记录就完全以库为准（改密码有效）
        "loginEnabled": access::panel_auth_enabled(),
    }))
}

/// `POST /api/panel/refresh` —— 用长效 refresh 轮换出新的双令牌。
///
/// 前端在 access 过期（401）后先静默调这里，成功则原请求重试、用户无感；
/// refresh 也失效（过期 / 重放检测触发）才真正跳登录页。
pub async fn panel_refresh(
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(session) = access::rotate_session(&headers) else {
        return management_error(401, "登录已过期，请重新登录");
    };
    issue_response(session, tokens_in_body(&headers, &query))
}

/// `POST /api/panel/logout` —— 撤销当前会话链（会话 cookie 清除）。
pub async fn panel_logout(headers: HeaderMap) -> Response {
    access::revoke_session(&headers);
    let mut response = ok_json(serde_json::json!({ "loggedIn": false }));
    let clear = access::clear_cookie();
    if let Ok(value) = axum::http::HeaderValue::from_str(&clear) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

fn management_error(status: i32, message: &str) -> Response {
    errors::management_error(status, message)
}

#[cfg(test)]
mod tokens_in_body_tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderName, HeaderValue};
    use std::collections::HashMap;

    /// 探针槽位（`LAST_ISSUED_PROBE`）是进程级的，本模块每条测试都会写它 ——
    /// 并行跑会互踩（A 刚记住的值被 B 覆盖，A 的有效性判据就凭空变 false）。
    /// 用这把锁把「写槽位 + 判槽位」的那几段串起来；跨 `.await` 持有是安全的：
    /// `#[tokio::test]` 每条测试各自一个 current_thread 运行时，只会让**另一个
    /// 线程**上的测试阻塞等待，不存在同线程重入。
    static PROBE_SLOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn hold_probe_slot() -> std::sync::MutexGuard<'static, ()> {
        PROBE_SLOT_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    fn query_with(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// 探针 cookie 的上行文本（一枚）。
    fn probe_cookies(value: &str) -> String {
        format!("{PROBE}={value}")
    }

    /// 会话 cookie 的上行文本：一枚装两段（与 `access::issue_cookie` 同形）。
    fn session_cookie_of(session: &access::IssuedSession) -> String {
        format!("{}={}.{}", access::ACCESS_COOKIE, session.access_token, session.refresh_token)
    }

    /// 从一条 `Set-Cookie` 里取出会话 cookie 的值（去掉属性段）。
    fn cookie_value_of(set_cookie: &str) -> Option<&str> {
        set_cookie
            .split(';')
            .next()?
            .strip_prefix(&format!("{}=", access::ACCESS_COOKIE))
    }

    // 别名而非重新字面量化：探针名字必须与 `access` 里那位常量同源，
    // 否则改了名字测试还全绿（生产的探针 cookie 就再也没人对得上）。
    const PROBE: &str = access::PROBE_COOKIE;

    /// 判据是**探针值对得上刚发的那把**（服务器端自持，2026-09-29 的现场教训）：
    ///   · 在场且等于刚发的值 → cookie 通道真的通了，响应体与旧版逐字一致
    ///     （令牌只在 HttpOnly cookie 里，JS 读不到）；
    ///   · 缺席 / 是同宿主其它来源写下的旧值（cookie 不分端口，fnOS :5666 中转
    ///     与 :3065 直连共用一份罐）→ 判不通，令牌进响应体。
    /// 从前这里要**两枚都对得上**，因为登录响应发两条 Set-Cookie；登录改成只发
    /// 一条之后，探针也跟着收成一枚 —— 判据的形状要和被预测的对象一致。
    #[test]
    fn the_probe_cookie_must_match_the_recently_issued_value() {
        let _serial = hold_probe_slot();
        remember_issued_probe("fresh-a");

        let headers = headers_with(&[("cookie", probe_cookies("fresh-a").as_str())]);
        assert!(
            !tokens_in_body(&headers, &HashMap::new()),
            "探针对得上时不许把令牌塞进响应体（直连环境的原样行为）"
        );

        // 陈值（升级前那版留下的、或同宿主另一端口写下的）→ 判不通
        let stale = headers_with(&[("cookie", probe_cookies("stale-a").as_str())]);
        assert!(tokens_in_body(&stale, &HashMap::new()));

        // 同名多条（罐里留着上一轮的残本）：期望值在其中就算对得上，
        // 与 `access::cookie_values` 的全量口径一致
        let repeated = headers_with(&[(
            "cookie",
            format!("{PROBE}=old-a; {PROBE}=fresh-a").as_str(),
        )]);
        assert!(!tokens_in_body(&repeated, &HashMap::new()));
    }

    /// 中转剥了 cookie（探针不在场）→ 令牌进响应体，**哪怕前端标记没穿过
    /// 来** —— 服务器自己能看见 cookie 缺席，不依赖任何请求头穿过中转。
    #[test]
    fn a_cookie_stripping_environment_gets_tokens_in_the_body() {
        let _serial = hold_probe_slot();
        remember_issued_probe("a");
        let headers = headers_with(&[]);
        assert!(tokens_in_body(&headers, &HashMap::new()));
    }

    /// 前端标记走两条通道（头 + URL 参数）：中转剥自定义请求头时，
    /// query 上的标记照样生效 —— 登录请求能到服务器，query 就完整。
    #[test]
    fn the_marker_travels_by_header_or_by_query() {
        let _serial = hold_probe_slot();
        remember_issued_probe("fresh-a");
        let pair = probe_cookies("fresh-a");

        // 显式标记**优先于**「探针说通道完好」：前端明确要求走响应体时，
        // 即便探针对得上也把令牌放进去（两侧客户端都认，功能无损）。
        let headers = headers_with(&[
            ("x-panel-auth-mode", "body"),
            ("cookie", pair.as_str()),
        ]);
        assert!(tokens_in_body(&headers, &HashMap::new()));
        // 参数标记：头被剥了也认
        let headers = headers_with(&[("cookie", pair.as_str())]);
        assert!(tokens_in_body(
            &headers,
            &query_with(&[("auth-mode", "body")])
        ));
        // 认不出的标记值不算数：落到探针有效性判据上 —— 探针对得上，
        // 于是这里判的是「走 cookie」（与上一条互为对照，证明那个标记
        // 没被当成"任何值都算 body"）
        assert!(
            !tokens_in_body(&headers, &query_with(&[("auth-mode", "cookie")])),
            "未知取值的标记不该改变判据，应回落到探针结论"
        );
        // 探针值对不上时，认不出的标记也不影响「令牌进响应体」这个安全默认
        let stale = headers_with(&[("cookie", probe_cookies("nope-a").as_str())]);
        assert!(tokens_in_body(
            &stale,
            &query_with(&[("auth-mode", "cookie")])
        ));
    }

    /// 探针端点本身的两发（**逐字节检查响应头**：种了几条 Set-Cookie 是这个
    /// 改动的全部立意，只测判据函数测不到它）。
    #[tokio::test]
    // 跨 await 持锁是**这里**故意的：`#[tokio::test]` 每条测试一个 current_thread
    // 运行时，守卫只会让另一个线程上的测试阻塞等待槽位，不存在同线程重入死锁；
    // 换成 async Mutex 反而要让整条测试变成 await 密集型，为一把测试用的锁不值。
    #[allow(clippy::await_holding_lock)]
    async fn the_probe_endpoint_plants_one_cookie_and_needs_it_back() {
        let _serial = hold_probe_slot();

        // 第一发（没有任何探针 cookie）：**一条** Set-Cookie + 值进响应体
        let response = cookie_probe(HeaderMap::new(), Query(HashMap::new())).await;
        let planted: Vec<String> = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_string))
            .collect();
        assert_eq!(
            1,
            planted.len(),
            "探针只该下发一条 Set-Cookie —— 与登录响应同形；多条正是被中转拼接的那一格"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("探针响应体可读");
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(false, payload["data"]["roundtrip"]);
        let first = payload["data"]["token"].as_str().unwrap().to_string();
        assert!(
            planted[0].starts_with(&format!("{PROBE}={first};")),
            "探针的名字与值要下发的是它自己，实得 {:?}",
            planted[0]
        );

        // 第二发（直连环境：探针回来了）→ roundtrip true
        let headers = headers_with(&[("cookie", probe_cookies(&first).as_str())]);
        let response = cookie_probe(headers, Query(query_with(&[("expect", &first)]))).await;
        let payload: serde_json::Value = payload_of(response).await;
        assert_eq!(true, payload["data"]["roundtrip"]);

        // 第二发（中转剥了 cookie / 带的是同宿主的旧探针）→ false
        let headers = headers_with(&[("cookie", probe_cookies("an-old-value").as_str())]);
        let response = cookie_probe(headers, Query(query_with(&[("expect", &first)]))).await;
        let payload: serde_json::Value = payload_of(response).await;
        assert_eq!(
            false, payload["data"]["roundtrip"],
            "探针值对不上时必须判不通（令牌随后走响应体那条更宽的路）"
        );

        // 没带 expect（第一发的形态）不再被当第二发：它自己的作用是把探针种下去
        let response = cookie_probe(HeaderMap::new(), Query(HashMap::new())).await;
        let planted: Vec<String> = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_string))
            .collect();
        assert_eq!(1, planted.len(), "每发最多种一枚，不多发");
    }

    async fn payload_of(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("探针响应体可读");
        serde_json::from_slice(&bytes).unwrap()
    }

    /// 直连环境的**静默续期**不许把裸令牌吐进响应体（2026-09-29 复核时发现的
    /// 一条既有缺陷）：`web_shim` 早先把 `?auth-mode=body` 写成无条件发送，于是
    /// 每两小时一次续期都会让令牌变成 JS 可读、并被落进 localStorage ——
    /// 「直连环境令牌只在 HttpOnly cookie 里」这条性质在一次续期之后就失效了。
    /// 客户端改成只在本地存过令牌时才发标记；这一条钉住服务端那一半：
    /// **没有标记 + 探针对得上 = cookie 模式 = 响应体里没有令牌**，
    /// 而新令牌仍随**一条** `Set-Cookie` 下发（会话照续）。
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_direct_session_refreshes_without_putting_tokens_in_the_body() {
        let _serial = hold_probe_slot();
        remember_issued_probe("direct-a");
        let session = access::IssuedSession::new_session();
        let cookie = format!("{PROBE}=direct-a; {}", session_cookie_of(&session));

        let response = panel_refresh(
            headers_with(&[("cookie", cookie.as_str())]),
            Query(HashMap::new()),
        )
        .await;
        assert!(response.status().is_success(), "cookie 模式的续期应成功");
        let set_cookies: Vec<String> = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_string))
            .collect();
        let payload = payload_of(response).await;
        assert!(
            payload["data"]["accessToken"].is_null(),
            "直连续期的响应体不许带访问令牌，实得 {:?}",
            payload["data"]
        );
        assert!(payload["data"]["refreshToken"].is_null());
        assert_eq!(
            1,
            set_cookies.len(),
            "续期也只该下发一条 Set-Cookie（多条就会被合并型中转拼坏）"
        );

        // 对照：同一个（已轮换过的）链，客户端**带标记**时令牌必须进响应体 ——
        // 少了这一格，上面的"没有令牌"就可能是「续期根本没发新令牌」
        let rotated = cookie_value_of(&set_cookies[0]).expect("Set-Cookie 里应有新的会话对");
        let marked = format!("{PROBE}=direct-a; {}={rotated}", access::ACCESS_COOKIE);
        let response = panel_refresh(
            headers_with(&[
                ("cookie", marked.as_str()),
                ("x-panel-auth-mode", "body"),
            ]),
            Query(HashMap::new()),
        )
        .await;
        assert!(response.status().is_success());
        let payload = payload_of(response).await;
        assert!(
            payload["data"]["accessToken"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "显式标记必须让令牌进响应体（中转环境的唯一通路）"
        );
    }
}
