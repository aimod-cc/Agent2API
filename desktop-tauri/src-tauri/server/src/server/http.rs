//! axum Router 组装：路由表、CORS、API Key 检查、404/405 兜底、body 限制。
//!
//! 与 Node 版 server.mjs 的 `createRequestHandler`（672-991 行）逐条对齐：
//!   - 面板面（`/api/*` 与静态界面）每个响应都带 CORS 头（含 404 与错误响应）
//!     —— Node 版在最外层无条件下发；OPTIONS 直接回 204（预检不需要业务逻辑）
//!   - 网关面（`/v1/*`）的 CORS 默认**关**，由设置页「安全 → 网关跨域访问」
//!     打开（见 [`cors_gateway`] 与 `config::KEY_CORS_ENABLED`）—— 它是真正转发
//!     上游的那一面，`*` 不该无条件开着
//!   - 未配置 API Key 时全部放行；配置后由中间件统一比对
//!   - 404 文案 `Not found: <METHOD> <path>`
//!   - 未捕获错误统一走 errors::GatewayError → OpenAI 风格 payload + 500
//!
//! ── 路由分组（后续切片照这个模式扩展）────────────────────────
//!   `public`    免鉴权：/health、面板登录（/api/session 已挪 protected）
//!               （Node 版这三条确实都没调 checkApiKey）
//!   `protected` 需鉴权：/api/config、/api/logs*、/api/stats*、/api/retention、
//!               /api/accounts*、/api/proxies*、/api/custom-providers*、
//!               /api/usage、/api/checkin*、/api/activity/*、/api/sanitize、
//!               /api/auto-checkin*、/api/update/*、
//!               /api/session/login/*、/api/session/refresh|logout、/auth/*
//!
//! 中间件只挂在 `protected` 上，而不是「全局中间件 + 白名单」：
//! Node 版是每个分支各自 `if (!checkApiKey(req)) return unauthorized(res)`，
//! 分组写法更贴近这个语义，新增路由时也不会忘记加检查（放错组一眼能看出来）。
//!
//! ── 路由匹配的一个坑 ──────────────────────────────────────
//! `/api/accounts/{id}` 与 `/api/accounts/export` 这类静态子路径在同一个
//! Router 里必须共存：matchit 的优先级是「静态 > 参数」，所以不用像 Node 版
//! 那样靠代码顺序保证 export/import 不被当成账号 id —— 但也**不能**注册
//! `/api/accounts/{*rest}` 这种通配（它会与方法不匹配检查互相干扰）。
//! 因此这里把每条子路径显式列出来。

use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, patch, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::server::api;
use crate::server::core::upstream::usage::scope_downstream_request_id_from_headers;
use crate::server::errors;
use crate::server::logging;
use crate::server::ServerState;

/// 管理面请求体上限：32MB（对应 Node 版 MAX_BODY_SIZE）。
/// 只约束面板路由（/api/* 管理接口）与手动 `to_bytes` 的读取；
/// 网关面使用独立的可选上限。
pub const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// 原生手机端与网关跨源，账号、Key、插件设置和定时任务会发 PATCH。
/// 预检只声明可用方法，实际请求仍由管理面鉴权；跨源凭证显式放在请求头中。
const CORS_METHODS: &str = "GET, POST, PUT, PATCH, OPTIONS, DELETE";
/// CORS 允许的请求头。
///
/// ── 为什么不是「逐字照抄 Node 版」了 ──────────────────────────
/// 前三项与 Node 版一致。后面三项是给**手机 APK** 补的：APK 把界面打进包里，
/// 页面 origin 是 `http://localhost`（Capacitor 的 WebView），请求网关就是跨源，
/// 而跨源请求必须显式带会话令牌 —— 服务端的 cookie 是另一个 origin 的，
/// 浏览器不会替它带上，只能走 `x-panel-token` / `x-panel-refresh` 头（与
/// 网页端中转模式同一条路，见 access::access_candidates）。
///
/// `x-panel-auth-mode` 是登录时要求「令牌进响应体」的标记（见 api::panel 的
/// `tokens_in_body`）—— APK 没有可用的 cookie 通道，登录必须拿得到 body 里的令牌。
///
/// 补这三项不放松任何准入：预检只声明「允许跨源发这些头」，能不能用仍由
/// `require_api_key` 判；且 `Allow-Origin: *` 下浏览器不会替跨源请求带 cookie，
/// 凭证只能显式放进请求头 —— 这正是手机端要的形态。
const CORS_HEADERS: &str =
    "Content-Type, Authorization, x-api-key, x-goog-api-key, x-panel-token, x-panel-refresh, x-panel-auth-mode, x-panel-entry, x-agent2api-client, x-title, x-client-type, x-cerebras-3rd-party-integration";

/// 组装完整路由（面板 + 网关**同端口**：默认形态与桌面壳）。
///
/// 分端口部署（headless 设了 `AGENT2API_PANEL_PORT`）时不要用本函数：
/// 用 [`panel_router`] + [`gateway_router`] 各挂一个监听（见 `mod::start`）。
async fn retired_proxy_feature() -> Response {
    errors::management_error(410, crate::server::core::proxy_pool::RETIRED_HINT)
}

async fn retired_provider_login() -> Response {
    errors::management_error(410, "请从添加账号页面选择当前提供商声明的登录方式；旧版默认登录入口已停止支持。")
}

pub fn router(state: ServerState) -> Router {
    // 单端口形态下 /health 由 `gateway_router` 统一登记，避免与 `panel_router`
    // 合并时触发 axum 重复路径 panic；分端口形态下两者各挂一个监听，
    // `panel_router` 自己带上 /health 供网页面板、远端桌面与手机端探活。
    panel_router_inner(state.clone(), false).merge(gateway_router(state))
}

/// 管理面路由：管理界面（静态文件 fallback）+ `/api/*` + `/health`。
///
/// 分端口形态下它单独监听 `AGENT2API_PANEL_PORT` —— 面板端口可以不暴露
/// 公网（防火墙 / compose 不映射），管理面就整体留在内网。
pub fn panel_router(state: ServerState) -> Router {
    panel_router_inner(state, true)
}

fn panel_router_inner(state: ServerState, include_health: bool) -> Router {
    // GET /api/session 原本在免鉴权组（「前端首屏在配置 Key 之前也要能读」，
    // 见 session.rs），后来挪进 protected：桌面壳的管理请求由壳自动带第一把
    // Key，不受影响；而 headless/公网形态下它暴露账号昵称、各家健康状态等
    // 部署信息，不该在无 Key 的世界里裸奔（网页端 bridge 首次 401 会引导输入）。
    //
    // `/api/endpoints`（逆向出的接口清单）随实现搬到提供商插件后已删除：
    // 网关手里不再有那张表，也就没有可展示的东西。
    let mut public = Router::new()
        // 面板登录：调用方此时没有任何凭证，必须挂 public —— 安全由
        // 失败锁定（同 IP 连续 5 次锁 5 分钟）与 bcrypt 校验成本承担
        // （见 api::panel 与 access 的模块头）。未配置管理员的部署
        // （桌面形态）这条返回 404，等于功能不存在。
        .route("/api/panel/login", post(api::panel::panel_login))
        // 注册 / 会话刷新 / 登出：同为「认证边界」端点 —— 调用方要么还没有
        // 凭证（setup / login），要么凭证本身就是它们的主张（refresh 带
        // refresh cookie、logout 撤自己的会话），挂 public 由端点自理。
        .route("/api/panel/status", get(api::panel::panel_status))
        .route("/api/panel/branding", get(api::branding::get))
        .route("/api/panel/branding/logo", get(api::branding::logo))
        .route("/api/panel/setup", post(api::panel::panel_setup))
        .route("/api/panel/refresh", post(api::panel::panel_refresh))
        .route("/api/panel/logout", post(api::panel::panel_logout))
        // ALTCHA 领题：与 status / setup 同为「认证边界」端点 —— 领题时
        // 用户还没有任何凭证（开关关闭时回 400，前端跳过校验）
        .route("/api/panel/captcha", get(api::panel::captcha_challenge))
        .route("/api/panel/turnstile", get(super::panel_captcha::widget))
        .route("/api/plugin-captcha/frame/{engine}", get(super::plugin_captcha::frame))
        // 会话传输探测（登录页连打两发）：同为 public —— 探测在登录之前，
        // 只种/读一枚 60 秒寿命的探针 cookie，不建立会话、不校验值
        // （见 api::panel::cookie_probe）
        // any 而不是 get：探针要与登录**同动词**（POST）—— 有的中转按方法
        // 区别对待 Set-Cookie，只测 GET 会误报「cookie 通道完好」
        .route("/api/panel/cookie-probe", any(api::panel::cookie_probe))
        .route("/api/panel/oauth/start", get(api::panel_oauth::get_oauth_start))
        .route("/api/panel/oauth/start-url", post(api::panel_oauth::post_oauth_start_url))
        .route("/api/panel/oauth/poll", get(api::panel_oauth::get_oauth_poll))
        .route("/api/panel/oauth/callback", get(api::panel_oauth::get_oauth_callback))
        .route("/api/panel/oauth/exchange", post(api::panel_oauth::post_oauth_exchange))
        // CatPaw 网页登录的回调路由已随实现搬到插件：它的登录是**双通道**
        // （插件自己 bind 的 loopback 回调 + 上游 poll-token 兜底），回调落在
        // 插件进程的端口上，不再经过网关的 `/api/session/login/*`。
        // 远程网页登录回调中转：网页 shim 使用官方授权页的 redirect 分支，
        // 浏览器把授权码以 GET 查询串带回当前面板。调用方是上游授权页，不能
        // 携带管理 API Key，因此由一次性任务 state 保护。参数形状不看 provider
        // —— 网关只转发查询串，解释权在插件。
        .route("/api/session/login/wasm-callback", get(api::plugin_login::callback))
        .route("/api/session/login/wasm-callback/{flow}", get(api::plugin_login::callback_with_flow))
        .route("/auth/callback-accio", get(api::plugin_login::callback))
        .route(
            "/api/session/login/remote-callback",
            get(api::session::login_remote_callback),
        )
        // KukuAI 短信登录收尾（百度通行证）：壳侧在登录窗口跳转 success.html
        // 后读取 WebView2 Cookie 存储（BDUSS 是 HttpOnly，页面脚本读不到），
        // 把 state + 登录态 Cookie 一并 POST 交到这里。**免鉴权**：调用方是
        // 壳侧进程（登录窗口），不带 API Key；安全性由登录任务的一次性 state
        // 承担（与远程回调中转同款）。
        .route(
            "/api/session/login/kuku/complete",
            post(api::session::login_kuku_complete),
        )
        // OrcaTerm 网页登录收尾（**兜底入口**）：正式链路是官方 OAuth —— 壳侧
        // 把 `orcaterm://oauth_callback?session_id=…` 交给
        // `/api/session/login/callback`，由后端 `OAuthExchangeToken` 换令牌
        // （见 `providers/orcaterm/login.rs` 模块头）。这里留给「调用方手里已有
        // 一枚现成令牌」的场景：把 state + 令牌一并 POST 过来，同样探活通过才落库。
        // **免鉴权**：调用方是壳侧进程（登录窗口），不带 API Key；安全性由登录
        // 任务的一次性 state 承担（与 kuku/complete 同款）。
        .route(
            "/api/session/login/orcaterm/complete",
            post(api::session::login_orcaterm_complete),
        )
        // Antigravity 网页登录的回调：**浏览器 302 到这里**（Google 授权页完成
        // 后顶层导航回我们发起时登记的 redirect_uri）。路径 `/oauth-callback`
        // 是 Google 侧登记/参考实现逐字使用的那个（`Antigravity-Manager`
        // `oauth_server.rs`），不是我们自己挑的。
        // 免鉴权的理由与 CatPaw / Accio 几条 loopback 回调同一句：
        // 调用方是用户的浏览器，它没有我们的 API Key；安全性由本次登录任务
        // 生成的一次性 state 承担（逐字比对见处理函数与 core::login）。
        .route(
            "/oauth-callback",
            get(api::session::login_antigravity_callback),
        )
        // LobsterAI 网页登录的 loopback 回调：**浏览器 302 到这里**。
        // ⚠️ 这一条的路径**没有带家名后缀**，与上面几条自作主张的名字风格
        // 不一致 —— 这是有意的：`redirect_uri` 是
        // 我们拼给上游门户的地址，门户按它回落，而门户是否对回调路径有白名单
        // **没有实测支撑**。参考实现用的就是裸 `/auth/callback`，这里跟随那条
        // 已验证的形状，不为了命名风格去赌一次未经验证的兼容性。
        // 该路径在本仓未被其它家占用（其余几家分别是 `-{vendor}` /
        // `/oauth/callback` / `/oauth-callback`）。
        // 免鉴权的理由与上面几条同一句：调用方是用户的浏览器，它没有我们的 API Key；
        // 安全性由本次登录任务的一次性 state 承担。
        .route(
            "/auth/callback",
            get(api::session::login_lobsterai_callback),
        )
        // ── 插件 UI 资源（`/plugins/{pack}/ui/*`）──
        // 插件包可以带页面（签到中心这类「只有装了插件才有意义」的功能），
        // 由网关出静态资源、客户端 iframe 嵌入。**不挂 protected**：iframe
        // 的请求带不上面板令牌头，而页面本身不含任何数据（只是 HTML/JS/CSS），
        // 真正的数据请求仍走 `/api/*`（全部挂 protected）。这与静态 `ui/`
        // 目录同一档暴露面 —— `ui/index.html` 同样不鉴权。
        //
        // 边界检查在 `plugin_host::resolve_ui_file`：只服务**已启用**包的
        // `ui/` 目录，`..` 与绝对路径一律拒绝。
        //
        // 外部进程类插件的页面把数据请求发到 `ui/api/...`（由宿主反向代理到插件本地服务），
        // 因此该路由接受任意方法；`plugin_ui::serve` 对静态路径只放行 GET/HEAD，
        // 对 `api/` 前缀才转发并保留原始方法。
        .route(
            "/plugins/{pack}/ui/{*rest}",
            axum::routing::any(api::plugin_ui::serve),
        )
        // ── 插件页的运行期资源（`/plugins/runtime/*`）──
        // iframe 里的插件页是独立文档：读不到宿主的 `ui/css/tokens.css`、拿不到
        // 宿主已加载的 React / 组件库，也读不到 `ui/assets/providers/` 的图标。
        // 于是它只能自绘控件、手抄色板、用首字母代替品牌图标 —— 三样都会与宿主
        // 漂移，表现成「迁移过来的页面长得不一样」。
        //
        // 这条路由把那三类资源原样出给 iframe（内容编进二进制，桌面形态下网关
        // 不知道 `ui/` 目录在哪，见该文件模块头）：
        //   runtime/theme.css        → 设计令牌
        //   runtime/islands/ui.js    → 组件库 + React（`window.wbUiKit`）
        //   runtime/islands/ui.css   → 组件库样式（Tailwind 产物）
        //   runtime/providers/*.png  → 提供商图标
        //
        // 挂在 `{pack}` 路由之前：`runtime` 不能被当成包 id（它不含 `/ui/`，
        // 两条路由实际不会冲突，但顺序上先声明更不容易在将来被误改）。
        // 不挂 protected 的理由与上面那条逐字相同。
        .route("/plugins/runtime/{*rest}", get(api::plugin_theme::serve))
        // 仅按内容摘要提供已缓存图片；公开读取不触发下载，也不接受磁盘路径。
        .route("/plugins/script-icons/{file}", get(api::plugin_icons::serve))
        .route("/plugins/pack-icons/{file}", get(api::plugin_icons::serve_pack_icon))
        .route("/plugins/collector-icons/{pack_id}", get(api::local_collectors::serve_icon));

    // 需鉴权：Node 版对这些路径都调用了 checkApiKey
    let protected = Router::new()
        // GET /api/session（首屏状态）：从 public 组挪进来 —— 它会透出账号
        // 昵称、各家健康状态、路由中的账号等部署信息（字段清单见 session.rs），
        // 桌面壳的请求由壳带第一把 Key（gateway::request_builder）不受影响。
        .route("/api/session", get(api::session::get_session))
        .route("/api/settings/bootstrap", get(api::settings_bootstrap::get_bootstrap))
        .route("/api/panel/events", get(api::panel_events::events))
        .route(
            "/api/config",
            get(api::config_api::get_config)
                .post(api::config_api::post_config)
                // PUT 是 Agent2API 改造新增的**别名**（架构文档 §5 的接口表写作
                // GET/PUT）：走同一个处理函数，行为逐字一致。既有前端只发 POST，
                // 多注册一个方法不影响它；新前端按 §5 发 PUT 也能用。
                .put(api::config_api::post_config),
        )
        .route(
            "/api/logs",
            get(api::logs_api::query_logs).delete(api::logs_api::clear_logs),
        )
        .route("/api/logs/stats", get(api::logs_api::stats_logs))
        .route("/api/logs/download", get(api::logs_api::download_logs))
        // Node 版对 /api/logs* 的未知子路径（含 `/api/logs/` 上的非 GET/DELETE）
        // 返回管理 API 形状的 404（`{success:false,error:"Not found: <METHOD> <path>"}`），
        // 而不是全局兜底的 OpenAI 形状
        .route("/api/logs/", any(api::logs_api::not_found))
        .route("/api/logs/{*rest}", any(api::logs_api::not_found))
        // ── 统计报表与数据保留（切片 7 之后的扩展，非 Node 版对齐项）──
        // /api/stats/* 与 /api/retention 都挂 protected：
        // 它们能读到全部请求日志（含模型、账号、token 用量）并能删数据 / 改保留期，
        // 与 /api/logs 同级敏感，必须和日志接口一样走 API Key 检查。
        // 未知 /api/stats/* 子路径返回管理信封 404（照 logs_api::not_found 的做法，
        // 而不是全局兜底的 OpenAI 形状）—— 同一前缀下的 404 形状保持一致。
        .route("/api/stats/summary", get(api::stats_api::stats_summary))
        // 积分报表（按账号 × 天的实测积分消耗，来自余额快照）。与 summary 同组同鉴权，
        // 同样必须排在 `/api/stats/{*rest}` 通配之前
        .route("/api/stats/credits", get(api::stats_api::stats_credits))
        .route(
            "/api/stats/requests",
            get(api::stats_api::stats_requests).delete(api::stats_api::clear_stats_requests),
        )
        // 筛选下拉的候选清单（出现过的模型 / 提供商）。登记在 `/api/stats/requests`
        // 之后、`/api/stats/{*rest}` **之前**：通配兜底是 404，顺序反了会让这个
        // 端点永远拿到 404（形状还是管理信封，看起来就像路径拼错了）
        .route(
            "/api/stats/requests/filters",
            get(api::stats_api::stats_request_filters),
        )
        // 单条请求的完整详情（列表页走轻量列，点开详情或悬停标签时按需查完整大字段）。
        .route(
            "/api/stats/requests/detail",
            get(api::stats_api::stats_request_detail),
        )
        // 单条请求的原始正文（预览对话详情弹窗的数据源）。同样要排在通配之前
        .route(
            "/api/stats/requests/raw",
            get(api::stats_api::stats_request_raw),
        )
        // 手动终止一条在途请求（详情弹窗的「终止请求」按钮）。POST 且同样
        // 排在通配之前 —— 顺序理由与上面两条相同
        .route(
            "/api/stats/requests/terminate",
            post(api::stats_api::stats_request_terminate),
        )
        // 清理弹窗的预览统计（将删明细数 / 带报文数 / 库占用 / 压缩状态）
        .route(
            "/api/stats/requests/clear-preview",
            get(api::stats_api::stats_clear_preview),
        )
        // 压缩数据库（checkpoint + VACUUM，后台线程执行；重复触发 409）
        .route(
            "/api/stats/requests/compact",
            post(api::stats_api::compact_stats_db),
        )
        // 无尾段的 `/api/stats` 也登记成管理信封 404：这个前缀下没有「列表」端点
        // （报表有三条子路径），但同一前缀下的 404 形状必须一致 ——
        // 前端拼错路径时拿到的若是 OpenAI 形状，会误以为是转发链路的问题
        .route("/api/stats", any(api::stats_api::not_found))
        .route("/api/stats/", any(api::stats_api::not_found))
        .route("/api/stats/{*rest}", any(api::stats_api::not_found))
        // 保留期：GET 读三档天数，PUT（允许部分字段）更新并**立即**触发清理。
        // 与 /api/config 的区别：config 管鉴权与语言，这条只管数据保留策略 ——
        // 放在独立端点是因为它的写操作带副作用（删数据），不该混进 config 的
        // 「无副作用设置」里，误调一次 config 不该把历史数据裁掉。
        .route(
            "/api/retention",
            get(api::stats_api::get_retention).put(api::stats_api::put_retention),
        )
        // 请求重试：GET 读「次数 / 间隔」，PUT（允许部分字段）更新。
        // 与 /api/retention 同一模式独立成端点而不混进 /api/config：
        // config 是 Node 对齐项（apiKey / locale），重试是本壳新增的转发行为
        // 设置；这条没有「立即清理」类副作用，保存后对下一个失败请求生效。
        .route(
            "/api/retry",
            get(api::retry_api::get_retry).put(api::retry_api::put_retry),
        )
        // 上游请求超时（四项）：GET 读、PUT（允许部分字段）更新。
        // 与 /api/retry 同一模式、同一理由独立成端点：保存后对下一个请求
        // 立即生效（连接超时经由出网客户端，其余三项在各阶段自己的计时器上）。
        .route(
            "/api/timeouts",
            get(api::timeouts_api::get_timeouts).put(api::timeouts_api::put_timeouts),
        )
        .route(
            "/api/stream-keepalive",
            get(api::stream_keepalive::get_stream_keepalive)
                .put(api::stream_keepalive::put_stream_keepalive),
        )
        // 排队等待（次数 / 单次秒数）：走排队制的上游（目前是 Qoder 免费模型）
        // 在模型繁忙时回报「建议 N 秒后再来」，转发层据此退避重发几次。
        // 与 /api/timeouts 同一模式：保存后对下一个请求立即生效。
        .route(
            "/api/queue",
            get(api::queue_api::get_queue).put(api::queue_api::put_queue),
        )
        // 账号路由（策略 / 粘性 / 退避 / 垫底 / 熔断）：GET 读、PUT（部分字段）
        // 更新，保存后对下一个请求立即生效；queue 是候选队列的可见化端点
        // （账号页「路由」面板的数据源，排序实现与转发选路同一个函数）。
        .route(
            "/api/routing",
            get(api::routing_api::get_routing).put(api::routing_api::put_routing),
        )
        .route("/api/routing/errors", get(api::routing_errors::get).put(api::routing_errors::put))
        .route("/api/routing/parallel", get(api::routing_parallel::get).put(api::routing_parallel::put))
        .route("/api/routing/queue", get(api::routing_api::get_routing_queue))
        .route("/api/routing/workspace", get(api::routing_workspace::get_workspace))
        .route("/api/routing/groups", get(api::routing_groups::get_groups).put(api::routing_groups::put_group))
        .route("/api/routing/preview", post(api::routing_groups::preview))
        .route("/api/routing/profile", axum::routing::put(api::routing_workspace::put_profile))
        .route("/api/routing/sticky", get(api::routing_workspace::get_sticky))
        .route("/api/routing/sticky/clear", post(api::routing_workspace::clear_sticky))
        .route("/api/routing/sticky/candidates", get(api::routing_workspace::get_sticky_candidates))
        .route("/api/routing/sticky/rebind", post(api::routing_workspace::rebind_sticky))
        .route("/api/routing/replays", get(api::routing_workspace::get_replays))
        .route("/api/routing/flow", get(api::routing_flow::get_flow))
        .route("/api/routing/trace", get(api::routing_trace::get_trace))
        .route("/api/routing/trace/request", get(api::routing_trace::get_trace_request))
        // ── 调试模式（设置页「通用 → 调试模式」）──
        // GET/PUT 开关；traffic 是按 id 取原始报文的详情端点（列表接口不返回
        // 报文，见 debug_api 的模块头）。挂 protected：报文含上游 URL 与请求体。
        .route(
            "/api/debug",
            get(api::debug_api::get_debug).put(api::debug_api::put_debug),
        )
        .route("/api/debug/traffic", get(api::debug_api::get_traffic))
        // ── 数据保存位置（设置页「保存位置」）──
        // 只读概况（库在哪、多大、各表多少条）。挂 protected 与 /api/retention
        // 同级：它能读到「这台机器上有多少账号与请求记录」这类存储规模信息。
        // 改造前的两条写路由（relocate / progress）随「三类数据各自一个目录」
        // 的语义一起删除，理由见 `api::storage_api` 的模块头。
        .route("/api/storage", get(api::storage_api::get_storage))
        // ── 设置页「版本信息」──
        // 一次取全：版本 / 环境 / 路径 / 开关状态 / 关键计数（见 api::system_info
        // 的模块头）。挂 protected —— 数据目录、可执行文件路径与 Key 数量都属于
        // 管理面信息；免鉴权会把部署结构暴露给任何能访问端口的人。
        // `?hideUsername=1` 是**纯展示**参数（主目录前缀换成 `~`），由后端做
        // 脱敏，这样界面「复制全部信息」拿到的也是脱敏后的文本。
        .route("/api/system-info", get(api::system_info::get_system_info))
        // ── 数据结构升级（旧 JSON/JSONL → 统一 SQLite 库）──
        // 启动时**不自动迁移**，由用户在弹窗里点「升级」触发（需求：必须让用户
        // 知道数据换了存储形态、旧数据保留）。挂 protected：run 会写库里的
        // 全部业务表（账号、日志、统计、配置），与 /api/config 同级敏感。
        .route("/api/upgrade", get(api::upgrade_api::get_upgrade))
        .route("/api/upgrade/run", post(api::upgrade_api::run_upgrade))
        // ── 面板账户（设置页「账户」）──
        // 改密码要求旧密码并撤销其他会话；账号信息只回用户名与启用状态。
        // 两者都挂 protected：必须先登录（或带 Key）才谈得上「改自己的密码」。
        .route(
            "/api/panel/account",
            get(api::panel::panel_account),
        )
        .route(
            "/api/panel/change-password",
            post(api::panel::panel_change_password),
        )
        .route(
            "/api/panel/change-username",
            post(api::panel::panel_change_username),
        )
        .route(
            "/api/panel/ip-blacklist",
            get(api::panel::panel_ip_blacklist_get),
        )
        .route(
            "/api/panel/ip-blacklist/settings",
            axum::routing::put(api::panel::panel_ip_blacklist_settings_put),
        )
        .route(
            "/api/panel/ip-blacklist/ban",
            post(api::panel::panel_ip_blacklist_ban),
        )
        .route(
            "/api/panel/ip-blacklist/unban",
            post(api::panel::panel_ip_blacklist_unban),
        )
        .route(
            "/api/panel/ip-blacklist/clear",
            post(api::panel::panel_ip_blacklist_clear),
        )
        .route(
            "/api/panel/api-key-management",
            get(api::panel::panel_api_key_management_get)
                .put(api::panel::panel_api_key_management_put),
        )
        .route(
            "/api/panel/ip-whitelist",
            get(api::panel::panel_ip_whitelist_get),
        )
        .route(
            "/api/panel/ip-whitelist/settings",
            axum::routing::put(api::panel::panel_ip_whitelist_settings_put),
        )
        .route(
            "/api/panel/ip-whitelist/add",
            post(api::panel::panel_ip_whitelist_add),
        )
        .route(
            "/api/panel/ip-whitelist/remove",
            post(api::panel::panel_ip_whitelist_remove),
        )
        .route(
            "/api/panel/ip-whitelist/clear",
            post(api::panel::panel_ip_whitelist_clear),
        )
        .route(
            "/api/panel/safe-entry",
            get(api::panel::panel_safe_entry_get).put(api::panel::panel_safe_entry_put),
        )
        // ── 整库备份 / 恢复（密码加密完整包，兼容旧 SQL 导入）──
        // 挂 protected：导出把全部凭证写进指定路径，导入整体替换数据库，
        // 都是 /api/config 级别敏感；文件由后端按壳选的路径直读直写
        // （大文件不过 HTTP，见 api::backup_api 的模块头）。
        .route("/api/backup/export", post(api::backup_api::export_backup))
        .route("/api/backup/import", post(api::backup_api::import_backup))
        // 恢复进度（前端轮询）：恢复是一次同步长调用，接口在结束时才返回，
        // 没有这条端点界面就只能显示一个不知道要转多久的「恢复中…」。
        .route("/api/backup/progress", get(api::backup_api::restore_progress))
        // 网页端（含 Docker / LAN 面板）的两条：浏览器只能下载附件、上传文件，
        // 内容因此必须过 HTTP。upload 单独放宽请求体上限 —— 管理面外层是
        // 32MB，整库备份动辄上百 MB；这一层比外层更靠近处理函数，按 axum 的
        // 扩展覆盖规则（内层后写胜出）生效，见 `gateway_router` 里同一套说明。
        .route("/api/backup/download", get(api::backup_api::legacy_download_backup).post(api::backup_api::download_backup))
        .merge(
            Router::new()
                .route("/api/backup/upload", post(api::backup_api::upload_backup))
                .layer(axum::extract::DefaultBodyLimit::max(
                    api::backup_api::MAX_BACKUP_UPLOAD,
                )),
        )
        // ── 云同步（设置页「数据 → 云同步」）──
        // 挂 protected：上传把全部账号密文与网关 Key 送到远端，下载整体替换
        // 本机业务数据，保存写入远端凭据 —— 三者都是 /api/config 级别敏感。
        // 上传 / 下载要打外网传几 MB，壳侧为它们单独放宽了超时（见
        // `commands::cloud_sync_upload` / `cloud_sync_download`）。
        .route(
            "/api/cloud-sync",
            get(api::cloud_sync::get_settings).put(api::cloud_sync::put_settings),
        )
        .route("/api/cloud-sync/test", post(api::cloud_sync::post_test))
        .route("/api/cloud-sync/remote", get(api::cloud_sync::get_remote))
        .route("/api/cloud-sync/upload", post(api::cloud_sync::post_upload))
        .route("/api/cloud-sync/download", post(api::cloud_sync::post_download))
        .route(
            "/api/cloud-sync/import-key",
            post(api::cloud_sync::post_import_key),
        )
        // ── 账号管理（对照 workbuddy-account-routes.mjs）──
        // 用 any(...) 注册两条入口（无尾段 + 通配尾段），方法/路径的判定交给
        // api::accounts::dispatch —— 这是为了复刻 Node 版 tryHandle 的判定顺序
        // （见那边的注释：`DELETE /api/accounts/export` 会被当成账号 id）。
        // axum 的静态路由 + {id} 写法会把这类组合拆成 405，与 Node 分叉。
        // 单独登记尾斜杠形态：`/api/accounts/` 在 axum 的 `{*rest}` 里匹配不上
        // （通配要求至少一个非空段），不登记就会落到全局 404（OpenAI 形状），
        // 而 Node 版对它的响应是管理 API 形状的 404
        .route("/api/accounts", any(api::accounts::accounts_entry))
        .route("/api/accounts/", any(api::accounts::accounts_entry))
        .route("/api/accounts/{*rest}", any(api::accounts::accounts_entry))
        // ── Agent（本机 AI 客户端的配置接管）──
        // 全部固定路径：客户端的 id 走 body（与代理池同一约定，理由见
        // api::proxies 的模块头 —— 通配段会与 404 兜底互相干扰）。
        // 方法与形状见 api::agents 的模块头。
        .route("/api/agents", get(api::agents::list_agents))
        .route("/api/agents/gateway-context", get(api::agents::gateway_context))
        .route("/api/agents/models", get(api::agents::list_models))
        .route("/api/agents/profiles", post(api::agents::save_profiles))
        .route("/api/agents/apply", post(api::agents::apply_profile))
        .route("/api/agents/preview", post(api::agents::preview_profile))
        .route("/api/agents/restore", post(api::agents::restore_client))
        .route("/api/agents/import", post(api::agents::import_client))
        .route(
            "/api/agents/local-direct",
            get(api::agents::get_local_direct).put(api::agents::update_local_direct),
        )
        .route("/api/agents/local-direct/sync", post(api::agents::sync_local_direct))
        .route(
            "/api/agents/local-direct/ingest",
            post(api::agents::ingest_client_local_direct),
        )
        .route(
            "/api/agents/local-direct/client-stats",
            get(api::agents::client_local_direct_stats),
        )
        .route(
            "/api/agents/local-direct/device-name",
            axum::routing::put(api::agents::rename_client_local_direct_device),
        )
        .route("/api/agents/{id}/resources", get(api::agent_resources::get))
        .route("/api/agents/{id}/resources/preview", post(api::agent_resources::preview))
        .route("/api/agents/{id}/resources/apply", post(api::agent_resources::apply))
        // ── 工具服务（「工具服务」页的管理面）──
        // 上游提供商密钥、服务开关与超时、本机接入都要管理员权限，全部挂
        // protected。运行时端点（/skill、/mcp、/api/web-search）在网关面，
        // 见 `gateway_router` 的说明。
        .route("/api/tools/servers", get(api::tools::get_servers))
        .route("/api/tools/servers/{id}", axum::routing::patch(api::tools::patch_server))
        .route("/api/tools/custom-mcps", post(api::tools_custom::create_mcp))
        .route(
            "/api/tools/custom-mcps/{id}",
            get(api::tools_custom::get_mcp)
                .put(api::tools_custom::update_mcp)
                .delete(api::tools_custom::delete_mcp),
        )
        .route(
            "/api/tools/custom-mcps/{id}/install-spec",
            get(api::tools_custom::get_mcp_install_spec),
        )
        .route("/api/tools/custom-skills/inspect", post(api::tools_custom::inspect_skill))
        .route("/api/tools/custom-skills", post(api::tools_custom::create_skill))
        .route(
            "/api/tools/custom-skills/{id}",
            axum::routing::put(api::tools_custom::update_skill)
                .delete(api::tools_custom::delete_skill),
        )
        .route(
            "/api/tools/custom-skills/{id}/package",
            get(api::tools_custom::get_skill_package),
        )
        .route("/api/tools/providers", get(api::tools::get_providers))
        .route("/api/tools/api-keys", get(api::tools::list_api_keys))
        .route(
            "/api/tools/provider-selection",
            get(api::tools::get_selection).put(api::tools::put_selection),
        )
        .route(
            "/api/tools/providers/{provider}",
            axum::routing::put(api::tools::put_provider),
        )
        .route(
            "/api/tools/providers/{provider}/key",
            axum::routing::delete(api::tools::delete_provider_key),
        )
        .route("/api/tools/providers/{provider}/test", post(api::tools::test_provider))
        .route(
            "/api/tools/vision/config",
            get(api::tools::get_vision_config)
                .put(api::tools::put_vision_config)
                .delete(api::tools::delete_vision_config),
        )
        .route("/api/tools/vision/config/test", post(api::tools::test_vision))
        .route("/api/tools/image-generation/config", get(api::tool_image_admin::config)
            .put(api::tool_image_admin::save).delete(api::tool_image_admin::clear))
        .route("/api/tools/image-generation/jobs", get(api::tool_image_admin::jobs))
        .route("/api/tools/image-generation/jobs/{id}", axum::routing::delete(api::tool_image_admin::delete))
        .route("/api/tools/image-generation/files/{id}", get(api::tool_image_admin::download))
        .route("/api/tools/install-targets", get(api::tools::install_targets))
        .route("/api/tools/install-info", get(api::tools::install_info))
        .route("/api/tools/install-skill", post(api::tools::install_skill))
        .route("/api/tools/install-mcp", post(api::tools::install_mcp))
        .route("/api/tools/uninstall-skill", post(api::tools::uninstall_skill))
        .route("/api/tools/uninstall-mcp", post(api::tools::uninstall_mcp))
        .route("/api/tools/mcp-bridge/vision.js", get(api::tools::vision_bridge_script))
        .route("/api/tools/mcp-bridge/image-generation.cjs", get(api::tools::image_bridge_script))
        // ── 侧边栏布局（菜单的分组 / 顺序 / 显隐）──
        // 挂 protected：布局是用户配置，且写操作会改两端共用的那一份。
        // 桌面壳的管理请求由壳自动带 Key，网页端走面板会话，两端都不受影响。
        // 形状见 api::sidebar_layout 的模块头（`{layout: ...}`）。
        .route(
            "/api/sidebar-layout",
            get(api::sidebar_layout::get_layout).put(api::sidebar_layout::put_layout),
        )
        // ── 出网代理（EasyClash 实时读取 + 出口连通性测试 + 代理池）──
        // /api/proxies 与 /api/proxies/pool* 之外（如 /api/proxies/zzz）不注册
        // → 落到全局 404 兜底，与 Node 版「前缀判定不通过 → 全局兜底」一致。
        // pool 各条都是固定路径（id 走 body / query，不用 {id} 段 ——
        // 理由见 api::proxies 的模块头），方法判定在 proxies_entry 里。
        .route("/api/proxies", any(api::accounts::proxies_entry))
        .route("/api/proxies/system", any(api::accounts::proxies_entry))
        .route("/api/proxies/test", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool/update", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool/enable", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool/remove", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool/test", any(api::accounts::proxies_entry))
        .route("/api/proxies/pool/sync-clash", any(api::accounts::proxies_entry))
        .route("/api/proxies/settings", any(api::accounts::proxies_entry))
        // ── 已下线的订阅入口只返回状态，不再读取请求体或执行内核操作 ──
        .route("/api/subscriptions", any(retired_proxy_feature))
        .route("/api/subscriptions/{*rest}", any(retired_proxy_feature))
        // ── 积分 / 签到 / 运营活动（对照 server.mjs 871-911 行）──
        // 六条都挂在 protected（Node 版每条都调了 checkApiKey），
        // 失败时的 body 是 OpenAI 风格（那几条在 server.mjs 的大 try 里）
        .route("/api/usage", get(api::billing::get_usage))
        .route("/api/checkin/status", get(api::billing::checkin_status))
        .route("/api/checkin", post(api::billing::claim_checkin))
        .route(
            "/api/checkin/claim-and-report",
            post(api::billing::claim_and_report),
        )
        .route("/api/activity/banner", get(api::billing::activity_banner))
        .route(
            "/api/activity/ambassador",
            get(api::billing::activity_ambassador),
        )
        // WorkBuddy 国际版日活保活的模型链（签到中心「自动签到」卡里编辑）
        .route(
            "/api/checkin-keepalive",
            get(api::billing::get_keepalive).post(api::billing::save_keepalive),
        )
        // WorkBuddy 国际版日活任务的手动粒度入口（保活 / 领取 / 保活+领取）及详情/解锁
        .route("/api/checkin-activity", post(api::billing::run_activity))
        .route("/api/checkin-activity/status", get(api::billing::activity_status))
        .route("/api/checkin-activity/reset", post(api::billing::reset_activity))
        // ── 会话与登录 ──
        // 只读动态登录元数据也必须走管理面鉴权；不是任意 admin.action 通道。
        .route("/api/session/login/methods", get(api::session::login_methods))
        .route("/api/session/login/start", post(api::session::login_start))
        .route("/api/session/login/wait", get(api::session::login_wait))
        .route("/api/session/login/interaction", get(api::plugin_login::get).post(api::plugin_login::submit))
        .route("/api/session/login/cancel", post(api::session::login_cancel))
          // 网页登录的回调入口：壳侧登录窗口或远程网页面板把回调地址原样
          // POST 到这里（Tauri 不能像 Electron 那样在会话里注册协议处理器，
          // 见 api::session::login_callback 的说明）。与其他 login/* 一样在
          // protected 组 —— 它写账号库，必须过 API Key。
        .route("/api/session/login/callback", post(api::session::login_callback))
        .route("/api/session/login/sms/send", any(retired_provider_login))
        .route("/api/session/login/sms/verify", any(retired_provider_login))
        .route("/api/session/login/loomy/sms/send", any(retired_provider_login))
        .route("/api/session/login/loomy/sms/verify", any(retired_provider_login))
        .route("/api/session/login/tabbit/sms/send", any(retired_provider_login))
        .route("/api/session/login/tabbit/sms/verify", any(retired_provider_login))
        .route("/api/session/login/oauth/captcha-config", any(retired_provider_login))
        .route("/api/session/login/oauth/start", any(retired_provider_login))
        .route("/api/session/refresh", post(api::session::session_refresh))
        .route("/api/session/logout", post(api::session::session_logout))
        .route("/auth/login", post(api::session::auth_login))
        .route("/auth/logout", post(api::session::auth_logout))
        // ── 对话链路的四条入口（chat/completions / responses / messages /
        // messages/count_tokens）原本挂在这里，拆端口时挪进了
        // [`gateway_router`]（都查 API Key，转发语义归网关面）；
        // /v1/models 那条免鉴权探针同去。同端口形态经 `router()` 合并，
        // 行为与拆分前逐字一致。
        // 手动刷新模型清单（网关页按钮）：它会**真打上游**（各家的模型目录接口），
        // 所以和 /v1/chat/completions 一样必须过 API Key；GET /v1/models 那条
        // 免鉴权的只读探针不受影响（两者是不同的东西，见 api::models 模块头）。
        // 永远返回 2xx：逐家结果自己表达成败，理由见该模块头
        .route("/api/models/refresh", post(api::models::refresh_models))
        // 模型管理（启停 / 隐藏 / 映射）与网关 Key 列表：都是写配置的管理接口，挂 protected
        .route("/api/models/manage", get(api::model_manage::get_manage))
        .route("/api/models/compact-routes", get(api::compact_routes::get_routes).put(api::compact_routes::put_routes))
        .route("/api/models/title-routes", get(api::title_routes::get_routes).put(api::title_routes::put_routes))
        .route("/api/models/state", post(api::model_manage::set_state))
        .route("/api/models/state/batch", post(api::model_manage::set_state_batch))
        .route("/api/models/auto-enable", post(api::model_manage::set_auto_enable))
        .route("/api/models/mappings", post(api::model_manage::add_mapping))
        .route("/api/models/mappings/remove", post(api::model_manage::remove_mapping))
        // 自定义模型（手动登记上游目录里没有的模型）
        .route("/api/models/custom", post(api::model_manage::add_custom))
        .route("/api/models/custom/remove", post(api::model_manage::remove_custom))
        // 能力位覆盖（纠正对下游声明的那五个字段；只服务内置家，自定义家
        // 走 /api/custom-providers/models 的整表保存，见该 handler 的说明）
        .route("/api/models/capabilities", post(api::model_manage::set_capabilities))
        // models.dev 模型元数据（上游没声明的能力位与逐模型思考档位由它补齐）：
        // 开关 / 状态挂在设置页，刷新那条会**真打公网**（models.dev 的两份 JSON），
        // 所以与 /api/models/refresh 同级挂 protected。
        .route(
            "/api/models/metadata",
            get(api::model_meta::get_metadata).put(api::model_meta::put_metadata),
        )
        .route("/api/models/metadata/refresh", post(api::model_meta::refresh_metadata))
        // 模型测试（模型管理页操作列的「测试」）：会**真打上游、消耗额度**，
        // 与 /v1/chat/completions 同一量级的接口，必须挂 protected。
        // 结论失败也返回 2xx（上游的错误放在响应体的 status / error 里，
        // 理由见 api::model_test 模块头）
        .route("/api/models/test", post(api::model_test::run_model_test))
        .route("/api/models/test/images/{id}", get(api::images::download))
        // 模型行为指纹检测（模型测试弹窗「指纹检测」模式）：参考库状态/更新、探针生成与本地评分
        .route("/api/models/fingerprint/status", get(api::model_fingerprint::get_status))
        .route("/api/models/fingerprint/refresh", post(api::model_fingerprint::refresh_bank))
        .route("/api/models/fingerprint/challenges", post(api::model_fingerprint::generate_challenges))
        .route("/api/models/fingerprint/analyze", post(api::model_fingerprint::analyze))
        .route("/api/models/fingerprint/records", get(api::model_fingerprint::list_records).post(api::model_fingerprint::save_record))
        .route("/api/models/fingerprint/records/delete", post(api::model_fingerprint::delete_record))
        // ── AI 助手（侧边栏「AI 助手」页：对话 + 会话 + 页面内设置抽屉）──
        // 对话那条会**真打上游、消耗额度**（与 /v1/chat/completions、
        // /api/models/test 同一量级），设置那条写配置，三条一起挂 protected。
        // 对话做成流式（SSE），前端必须绕开桌面壳的桥（桥无流式且 60 秒超时）
        // 直接 fetch —— 挂在面板路由而不是 /v1/*，是为了不要求用户打开
        // 网关面的 CORS 开关，理由见 api::assistant 模块头。
        .route(
            "/api/assistant/config",
            get(api::assistant::get_config).put(api::assistant::put_config),
        )
        .route("/api/assistant/chat", post(api::assistant::chat))
        .route("/api/assistant/images/generations", post(api::assistant_images::generations))
        .route("/api/assistant/images/edits", post(api::assistant_images::edits))
        .route("/api/assistant/images/files/{id}", get(api::assistant_images::download))
        // 历史会话（左边那列对话）：列表 / 读 / 存 / 删 / 清空。存的是用户与
        // 助手聊过的正文，敏感度与设置同级，一起挂 protected。
        // `GET|DELETE /api/assistant/sessions` 是同一条路由的两个方法（清空走
        // DELETE），单条走带 `{id}` 的那条 —— 两条的顺序在 axum 里不影响匹配
        // （静态段优先于 `{id}` 参数段）。
        .route(
            "/api/assistant/sessions",
            get(api::assistant::list_sessions)
                .post(api::assistant::save_session)
                .delete(api::assistant::clear_sessions),
        )
        .route("/api/assistant/sessions/{id}/fork", post(api::assistant_history::fork))
        .route("/api/assistant/sessions/{id}/title", post(api::assistant_history::title))
        .route(
            "/api/assistant/sessions/{id}",
            get(api::assistant::get_session).delete(api::assistant::delete_session),
        )
        // ── 自定义提供商（用户自建上游端点：存储 + 管理）──
        // 与 /api/models/manage 同级敏感：写配置（customProviders 键）且「新建」
        // 会顺带写账号库，挂 protected。账号侧不经这里 —— 客户端走
        // /api/accounts（其 add 分派认 custom- 前缀的 provider id），
        // 两条入口最终都落在 `account_store::custom_accounts` 上。
        .route(
            "/api/custom-providers",
            get(api::custom_providers::get_custom_providers)
                .post(api::custom_providers::create_custom_provider),
        )
        .route(
            "/api/custom-providers/update",
            post(api::custom_providers::update_custom_provider),
        )
        .route(
            "/api/custom-providers/remove",
            post(api::custom_providers::remove_custom_provider),
        )
        // ── 「从其他工具导入」（「导入」分段的数据源）──
        // 扫描本机 cc-switch 数据库，响应携带 API Key 明文（导入动作需要），
        // 与上面的管理接口同级敏感，挂 protected。
        .route(
            "/api/import/cc-switch",
            get(api::import_sources::scan_cc_switch),
        )
        .route(
            "/api/import/zcode-switch",
            get(api::zcode_switch_import::scan_zcode_switch)
                .post(api::zcode_switch_import::import_zcode_switch),
        )
        // 模型清单的两条（第二阶段）：整表保存 / 服务端代理拉取上游清单。
        // 挂 protected 的理由与上面的管理四条相同；fetch-models 还会真打上游
        // （一次 GET {baseUrl}/models），与 /api/models/refresh 同级敏感。
        .route(
            "/api/custom-providers/models",
            post(api::custom_providers::set_custom_models),
        )
        .route(
            "/api/custom-providers/fetch-models",
            post(api::custom_providers::fetch_custom_models),
        )
        .route("/api/provider-settings", get(api::plugin_provider_settings::list).patch(api::plugin_provider_settings::configure))
        .route("/api/provider-settings/upstream-sync", post(api::plugin_provider_settings::sync_upstream))
        .route("/api/model-access/models", get(api::model_access::models))
        .route("/api/model-access/keys", get(api::model_access::list_keys))
        .route("/api/keys", get(api::keys_api::list_keys).post(api::keys_api::create_key))
        .route("/api/keys/{id}", patch(api::keys_api::update_key).delete(api::keys_api::delete_key))
        .route("/api/keys/{id}/clone", post(api::keys_api::clone_key))
        .route("/api/keys/{id}/reset-usage", post(api::keys_api::reset_key_usage))
        // ── 提供商插件包（一级菜单「提供商插件」）──
        // 各家 provider 的转发与账号实现都在用户安装的插件里。这些管理接口
        // **全部挂 protected**：装插件等于允许本机跑任意代码，与备份导入同级敏感。
        // 安装的 Bytes 提取器读取最终扩展：局部有限上限后写覆盖外层 32 MiB。
        .route("/api/plugins", get(api::plugins::list))
        .route("/api/plugins/startup", get(api::plugins::startup))
        .route("/api/plugins/tasks", get(api::plugin_tasks::list).patch(api::plugin_tasks::configure))
        .route("/api/plugins/tasks/run", post(api::plugin_tasks::run))
        .route("/api/task-plugins", get(api::task_plugins::list).post(api::task_plugins::create))
        .route("/api/task-plugins/import", post(api::task_plugins::import_plugin))
        .route("/api/task-plugins/install-store", post(api::task_plugins::install_store))
        .route("/api/task-plugins/parse", post(api::task_plugins::parse_script))
        .route("/api/task-plugins/preview", post(api::task_plugins::preview))
        .route("/api/task-plugins/captcha/poll", post(api::task_plugins::captcha_poll))
        .route("/api/task-plugins/captcha/complete", post(api::task_plugins::captcha_complete))
        .route(
            "/api/task-plugins/{id}",
            axum::routing::put(api::task_plugins::update)
                .patch(api::task_plugins::patch)
                .post(api::task_plugins::patch)
                .delete(api::task_plugins::remove),
        )
        .route("/api/task-plugins/{id}/export", get(api::task_plugins::export_single))
        .route("/api/task-plugins/{id}/export-zip", get(api::task_plugins::export_zip))
        .route("/api/task-plugins/{id}/permissions", post(api::task_plugins::patch))
        .route("/api/local-collectors", get(api::local_collectors::list))
        .route("/api/local-collectors/install-store", post(api::local_collectors::install_store))
        .route("/api/local-collectors/enable", post(api::local_collectors::set_enabled))
        .route("/api/local-collectors/uninstall", post(api::local_collectors::uninstall))
        .route("/api/local-collectors/{id}/export", get(api::local_collectors::export_pack))
        .route("/api/task-jobs", get(api::task_jobs::list).post(api::task_jobs::create))
        .route("/api/task-jobs/validate-cron", post(api::task_jobs::validate_cron))
        .route("/api/task-jobs/cron-preview", post(api::task_jobs::cron_preview))
        .route(
            "/api/task-jobs/{id}",
            axum::routing::put(api::task_jobs::update)
                .patch(api::task_jobs::patch)
                .post(api::task_jobs::patch)
                .delete(api::task_jobs::remove),
        )
        .route("/api/task-jobs/{id}/run", post(api::task_jobs::run_now))
        .route("/api/task-jobs/{id}/stop", post(api::task_jobs::stop_now))
        .route("/api/task-jobs/{id}/duplicate", post(api::task_jobs::duplicate))
        .route("/api/task-jobs/{id}/action", post(api::task_jobs::trigger_action))
        .route(
            "/api/task-jobs/{id}/runs",
            get(api::task_jobs::list_runs).delete(api::task_jobs::clear_runs),
        )
        .route("/api/plugins/helpers", get(api::plugin_helpers::list).patch(api::plugin_helpers::configure))
        .route("/api/plugins/desktop-launch/pending", get(api::plugin_desktop_launch::pending))
        .route("/api/plugins/desktop-launch/recovery-prepare", post(api::plugin_desktop_launch::recovery_prepare))
        .route("/api/plugins/desktop-launch/prepare", post(api::plugin_desktop_launch::prepare))
        .route("/api/plugins/desktop-launch/confirm", post(api::plugin_desktop_launch::confirm))
        .route("/api/plugins/desktop-launch/status", get(api::plugin_desktop_launch::status))
        .route("/api/plugins/desktop-launch/cancel", post(api::plugin_desktop_launch::cancel))
        .route("/api/plugins/desktop-launch/retry-start", post(api::plugin_desktop_launch::retry_start))
        .route("/api/plugins/desktop-launch/restore", post(api::plugin_desktop_launch::restore))
        .route("/api/plugins/desktop-launch/settings", post(api::plugin_desktop_launch::settings).patch(api::plugin_desktop_launch::configure))
        .route("/api/plugins/desktop-launch/isolated/close", post(api::plugin_desktop_launch::isolated_close))
        .route("/api/plugins/desktop-launch/isolated/focus", post(api::plugin_desktop_launch::isolated_focus))
        .route("/api/plugins/desktop-launch/remote-spec", post(api::plugin_desktop_launch::remote_spec))
        .route("/api/plugins/desktop-launch/remote-check", post(api::plugin_desktop_launch::remote_check))
        .route("/api/plugins/desktop-launch/remote-prepare", post(api::plugin_desktop_launch::remote_prepare))
        .route("/api/plugins/desktop-import/chatglm/prepare", post(api::plugin_desktop_import::prepare))
        .route("/api/plugins/desktop-import/chatglm/confirm", post(api::plugin_desktop_import::confirm))
        .route("/api/plugins/desktop-import/chatglm/cancel", post(api::plugin_desktop_import::cancel))
        .route("/api/plugins/desktop-import/chatglm/status", get(api::plugin_desktop_import::status))
        .route("/api/plugins/permissions", get(api::plugin_permissions::list).patch(api::plugin_permissions::configure))
        .route("/api/plugins/settings", get(api::plugins::settings).patch(api::plugins::save_settings))
        .route("/api/plugins/capacity", get(api::runtime_capacity::get).patch(api::runtime_capacity::save))
        .route("/api/plugins/provider-settings", get(api::plugin_provider_settings::list).patch(api::plugin_provider_settings::configure))
        .route("/api/plugins/provider-settings/upstream-sync", post(api::plugin_provider_settings::sync_upstream))
        .route("/api/plugins/progress", get(api::plugins::progress))
        .route("/api/plugins/scripts/install", post(api::plugins::install_script))
        .route(
            "/api/plugins/scripts/install-archive",
            post(api::plugins::install_script_archive).route_layer(
                axum::extract::DefaultBodyLimit::max(api::plugins::MAX_SCRIPT_ARCHIVE_UPLOAD_BYTES),
            ),
        )
        .route("/api/plugins/scripts/change", post(api::plugins::change_script))
        .route("/api/plugins/scripts/settings", post(api::plugins::script_settings))
        .route(
            "/api/plugins/scripts/runtime",
            get(api::plugins::script_runtime).post(api::plugins::save_script_runtime),
        )
        .route("/api/plugins/scripts/runtime/test", post(api::plugins::test_script_runtime))
        .route("/api/plugins/scripts/prompts", post(api::plugins::script_prompts))
        .route("/api/plugins/scripts/check", get(api::plugins::check_script_updates))
        .route("/api/plugins/scripts/catalog/refresh", post(api::plugins::refresh_script_catalog))
        .route(
            "/api/plugins/install",
            post(api::plugins::install).route_layer(axum::extract::DefaultBodyLimit::max(
                api::plugins::MAX_PACK_UPLOAD_BYTES,
            )),
        )
        .route("/api/plugins/uninstall", post(api::plugins::uninstall))
        .route("/api/plugins/{id}/export", get(api::plugins::export_pack))
        .route("/api/plugins/reload", post(api::plugins::reload))
        .route("/api/plugins/enable", post(api::plugins::set_enabled))
        .route("/api/plugins/provider", post(api::plugins::set_provider))
        // 应用内更新：查插件仓库的最新版 / 一键升级。同样挂 protected ——
        // 升级会下载并执行新二进制，敏感度与安装同级。
        .route("/api/plugins/update", get(api::plugins::check_update).post(api::plugins::run_update))
        // 商店页：查仓库里有什么可装 / 从仓库直接装（不要求已装过包）。
        // 「安装」同样能 spawn 任意二进制，敏感度与 /api/plugins/install 同级。
        .route("/api/plugins/release", get(api::plugins::release))
        .route("/api/plugins/install-from-release", post(api::plugins::install_from_release))
        .route(
            "/api/plugins/sources",
            get(api::plugin_third_party::list_sources)
                .post(api::plugin_third_party::add_source)
                .patch(api::plugin_third_party::update_source)
                .delete(api::plugin_third_party::delete_source),
        )
        .route("/api/plugins/sources/refresh", post(api::plugin_third_party::refresh_sources))
        .route("/api/plugins/third-party/prepare", post(api::plugin_third_party::prepare_install))
        .route("/api/plugins/third-party/confirm", post(api::plugin_third_party::confirm_install))
        // 出站词表与提供商范围修改请求正文，必须沿用管理面鉴权。
        .route(
            "/api/sanitize",
            get(api::sanitize::get_sanitize).put(api::sanitize::put_sanitize),
        )
        // 隐私脱敏配置与实时预览：敏感配置同样挂 protected。
        .route(
            "/api/privacy",
            get(api::privacy::get_privacy).put(api::privacy::put_privacy),
        )
        .route("/api/privacy/test", post(api::privacy::test_privacy))
        // ── 开发者角色兼容开关 ──
        // 与 /api/debug 同形的单开关端点（GET 读 / PUT 写），挂 protected：
        // 它决定出站请求里 developer 角色消息要不要归一成 system（改的是发给
        // 上游的请求体，敏感度与那两者同级）。转换实施点见
        // `core::upstream::payload` 的 send_body 角色归一层。
        .route(
            "/api/developer-role-compat",
            get(api::role_compat::get_role_compat).put(api::role_compat::put_role_compat),
        )
        // ── 第三方模型回答完自动折叠过程开关 ──
        // 与 /api/developer-role-compat 同形的单开关端点（GET 读 / PUT 写），
        // 挂 protected：它决定下发给客户端的 Responses 事件里要不要补阶段标记
        // （改的是协议字节，敏感度与角色归一同一级）。实施点见
        // `core::protocol::responses` 的 Responses 事件重建层。
        .route(
            "/api/reasoning-collapse",
            get(api::reasoning_collapse::get_reasoning_collapse)
                .put(api::reasoning_collapse::put_reasoning_collapse),
        )
        // ── Cline 伪装头的逐键覆盖 ──
        // 与 /api/sanitize 同形（GET 读 / PUT 写，响应体就是新状态），挂
        // protected：头集合决定出站请求「长得像不像官方客户端」，敏感度同级。
        // 默认值与合并语义在**提供商插件**里（网关只存用户那份覆盖表），
        // 见 `api::cline_headers` 的模块头。
        .route(
            "/api/cline/headers",
            get(api::cline_headers::get_cline_headers).put(api::cline_headers::put_cline_headers),
        )
        // ── 网关面跨域访问开关 ──
        // 与 /api/debug 同形的单开关端点（GET 读 / PUT 写），挂 protected：
        // 它决定 `/v1/*` 要不要应答浏览器跨源请求（见 api::cors 的模块头）。
        // 敏感度高一级 —— 打开等于把「转发上游、消耗额度」的能力交给任何网页，
        // 所以默认关，且改动会写进事件日志。
        .route(
            "/api/cors",
            get(api::cors::get_cors).put(api::cors::put_cors),
        )
        .route(
            "/api/quota",
            get(api::quota::get_settings).put(api::quota::put_settings),
        )
        // ── 保活换行丢弃开关 ──
        // 与 /api/sanitize、/api/debug 同形的单开关端点（GET 读 / PUT 写），挂
        // protected：它决定「声明了该能力位的提供商」的下发帧要不要丢掉只含换行
        // 的 content 分片 —— 改的是客户端看到的字节，敏感度与那两者同级。
        // 默认关（见 config::KEY_STRIP_NEWLINE_KEEPALIVE 的取舍说明）；在线可切是
        // 为了让「在真流量上验一次、不对立刻撤回」不需要重新构建镜像。
        .route(
            "/api/keepalive-strip",
            get(api::keepalive::get_keepalive_strip).put(api::keepalive::put_keepalive_strip),
        )
        // ── 长度截断的自动续写 ──
        // 与 /api/keepalive-strip 同一族（GET 读 / PUT 写、默认关、改的是客户端
        // 看得见的行为），比它多一项：一个布尔开关 + 一个有界整数（轮数上限）——
        // 上限是续写链两道停机里那道硬保险（相似度闸是软判据），两项合起来才
        // 决定一次请求最多打上游几回，所以挂在同一条端点上。
        // 挂 protected 的理由与那两者相同：开着它会为一次客户端请求多打若干次
        // 上游往返、多花账号额度（判据与代价见 core::upstream::continuation）。
        .route(
            "/api/auto-continue",
            get(api::auto_continue::get_auto_continue).put(api::auto_continue::put_auto_continue),
        )
        .route(
            "/api/safeguards",
            get(api::safeguards::get_safeguards).put(api::safeguards::put_safeguards),
        )
        // ── 会话图片压缩（默认开）──
        // 与 /api/auto-continue 同一族（GET 读 / PUT 写、改的是发给上游的
        // 字节）：开关 + 长边 / 质量 / 阈值三项一起挂在同一条端点上。挂 protected
        // 的理由与 /api/sanitize 相同 —— 它改写的是发给上游的请求体（本功能只作用
        // 在对话链路，生图 / 图片编辑走独立分支、不经过压缩）。
        .route("/api/web-tool-emulation", get(api::web_tools::get_settings).put(api::web_tools::put_settings))
        .route("/api/vision-compatibility", get(api::vision_compat::get_settings).put(api::vision_compat::put_settings))
        .route("/api/client-identification", get(api::client_identification::get_settings).put(api::client_identification::put_settings))
        .route("/api/client-identification/preview", post(api::client_identification::preview_settings))
        .route(
            "/api/image-compress",
            get(api::image_compress::get_image_compress)
                .put(api::image_compress::put_image_compress),
        )
        .route(
            "/api/usage-schedule",
            get(api::usage_schedule::get_usage_schedule)
                .put(api::usage_schedule::put_usage_schedule),
        )
        .route(
            "/api/branding",
            get(api::branding::get).put(api::branding::put)
                .layer(axum::extract::DefaultBodyLimit::max(3 * 1024 * 1024)),
        )
        // ── 机器人校验开关 ──
        // 与 /api/debug 同形的单开关端点（GET 读 / PUT 写），挂 protected：
        // 它决定登录 / 注册是否要求 ALTCHA proof-of-work，敏感度同级。
        .route(
            "/api/captcha",
            get(api::captcha::get_captcha).put(api::captcha::put_captcha),
        )
        .route(
            "/api/notifications",
            get(api::notifications::get_notifications).put(api::notifications::put_notifications),
        )
        .route(
            "/api/notifications/test",
            post(api::notifications::test_notification),
        )
        .route(
            "/api/panel/oauth/settings",
            get(api::panel_oauth::get_oauth_settings).put(api::panel_oauth::put_oauth_settings),
        )
        .route(
            "/api/panel/oauth/bind-url",
            post(api::panel_oauth::post_oauth_bind_url),
        )
        .route(
            "/api/model-pricing",
            get(api::model_pricing::get_model_pricing).put(api::model_pricing::put_model_pricing),
        )
        .route(
            "/api/model-pricing/fx/refresh",
            post(api::model_pricing::post_refresh_fx),
        )
        // ── 活动套餐通道的人机验证令牌池 ──
        // 与上面那条**不是一回事**：上面是网关自己的登录门槛（ALTCHA），这条是
        // 上游 ZCode 对活动套餐推理端点要求的阿里云验证码令牌（界面静默铸造、
        // 推给转发层按请求取用），见 `api::zcode_captcha` 的模块头。
        // 挂 protected：它是网关内部的运转状态，且写入会立即影响转发行为。
        .route(
            "/api/zcode/captcha",
            get(api::zcode_captcha::get_captcha).post(api::zcode_captcha::push_captcha),
        )
        .route(
            "/api/verification/captcha",
            get(api::zcode_captcha::get_captcha).post(api::zcode_captcha::push_captcha),
        )
        // 领取专用验证任务：不入模型令牌池，面板独占处理并回传当次结果。
        .route(
            "/api/zcode/claim-verification",
            post(api::zcode_claim_verification::verification),
        )
        // 令牌池的补货节奏设置（目标 / 轮询间隔 / 单轮上限）：与上面那条的
        // 分工见 `api::zcode_captcha_pool` 的模块头。stats 响应会把这三项
        // 带给铸造器，保存后下一轮轮询就生效。同样挂 protected。
        .route(
            "/api/zcode/captcha-pool",
            get(api::zcode_captcha_pool::get_captcha_pool)
                .put(api::zcode_captcha_pool::put_captcha_pool),
        )
        // 兼容旧设置页；所有校验与保存均转入通用插件设置通道。
        .route(
            "/api/zcode/version",
            get(api::zcode_version::get_version).put(api::zcode_version::put_version),
        )
        // ── 系统提示词与内容拦截降级 ──
        // 与 /api/sanitize 同为「出站内容处理」的开关，但形状不同（枚举 + 文件
        // 路径 + 一个运行期状态要一起返回），所以单独一条端点，见 api::prompt
        // 的模块头。挂 protected：它能改出站的 system 提示词，敏感度同级。
        .route(
            "/api/prompt",
            get(api::prompt::get_prompt).put(api::prompt::put_prompt),
        )
        .route("/api/prompt/rules", get(api::prompt_rules::get_settings).put(api::prompt_rules::put_settings))
        .route("/api/prompt/rules/preview", post(api::prompt_rules::preview_settings))
        // ── 定时签到（对照 server.mjs 726-746 行）──
        // 三条都在 Node 的最外层大 try 里，失败走 OpenAI 风格 body（含 run 的
        // 「签到正在执行中，请稍候」）—— 形状由 api::auto_checkin 自己保证。
        // Node 的判定是「path === '/api/auto-checkin' || path === '/api/auto-checkin/run'」，
        // 因此 `/api/auto-checkin/` 与 `/api/auto-checkin/xxx` 都落到全局 404，
        // 这里同样只注册这两条精确路径。
        .route(
            "/api/auto-checkin",
            get(api::auto_checkin::get_state).post(api::auto_checkin::configure),
        )
        .route("/api/auto-checkin/run", post(api::auto_checkin::run_now))
        // ── 定时签到的条目 ──
        // 总开关走上面的老接口；条目 CRUD / 立即执行在这里（分组理由见
        // api::checkin_schedules 的模块头）。挂 protected：写配置 + 触发真签到，
        // 敏感度与 /api/auto-checkin 同级。三条入口 any(...) 手工分发，
        // 与 /api/scheduled-tasks 同一取舍（统一 404，不落到 405 兜底）。
        .route("/api/checkin-schedules", any(api::checkin_schedules::entry))
        .route("/api/checkin-schedules/", any(api::checkin_schedules::entry))
        .route(
            "/api/checkin-schedules/{*rest}",
            any(api::checkin_schedules::entry),
        )
        // ── 签到记录明细台账 ──
        // GET 查询 / DELETE 清空（全清护栏 all=1，照 logs 的规则；筛选删除与
        // 查询共用同一份过滤链）。挂 protected：明细里有账号名与收益文案，
        // 敏感度与 /api/logs 一致。
        .route(
            "/api/checkin-records",
            get(api::checkin_records::query_records).delete(api::checkin_records::clear_records),
        )
        .route("/api/checkin-records/", any(api::logs_api::not_found))
        .route("/api/checkin-records/{*rest}", any(api::logs_api::not_found))
        // ── 签到中心的聚合快照 ──
        // 只读一条：分组与「今日已签」的判定复用批量签到同一对判据
        // （CHECKIN_PROVIDERS ∩ supports_checkin），见 api::checkin_center 的模块头。
        // 挂 protected：它能列出全部账号及其签到时间，敏感度与 /api/accounts 一致。
        .route("/api/checkin-center", get(api::checkin_center::get_center))
        // ── 猫猫旅行定时排程（国内版）──
        // GET 状态 / POST 改开关与时刻 / POST run 立即巡检一轮。
        // 与 /api/auto-checkin 同一形状（每天定点型），但**独立排程**：
        // 旅行与签到互不依赖，开关与时刻各自配（见 core::growth_scheduler）。
        // 挂 protected：POST run 会真打上游（派出 / 领奖），敏感度与签到同级。
        .route(
            "/api/travel-schedule",
            get(api::growth_schedule::get_state).post(api::growth_schedule::configure),
        )
        .route(
            "/api/travel-schedule/run",
            post(api::growth_schedule::run_now),
        )
        // ── Qoder UMID 组件（设备风控身份）──
        // GET 状态 / POST 安装（安装仅 Linux，见 api::qoder_umid 的模块头）。
        // 挂 protected：安装会向 npm 下载并落地一个可执行组件，敏感度与
        // /api/scheduled-tasks 同级。
        .route(
            "/api/qoder-umid",
            get(api::qoder_umid::get_status).post(api::qoder_umid::get_status),
        )
        .route("/api/qoder-umid/install", post(api::qoder_umid::install))
        // ── 间隔型定时任务（凭证自动维护 / 模型目录刷新 / 两个前端自动刷新）──
        // 挂 protected：它能改后端后台任务的执行节奏（间隔 1 分钟会让网关持续
        // 打上游），并触发真打上游的刷新，敏感度与 /api/retention 同级。
        //
        // 三条入口都是 any(...)、方法判定交给 `api::scheduled_tasks::entry` ——
        // 与 /api/accounts 同一取舍：拆成独立 axum 路由会让
        // 「已注册路径 + 未注册方法」变成 405 兜底，而这个前缀下希望统一给 404。
        // 单独登记尾斜杠形态：`/api/scheduled-tasks/` 在 `{*rest}` 里匹配不上
        // （通配要求至少一个非空段），不登记就会落到全局 404。
        .route("/api/maintenance", get(api::maintenance::overview))
        .route("/api/maintenance/{*rest}", any(api::maintenance::entry))
        .route("/api/scheduled-tasks", any(api::scheduled_tasks::entry))
        .route("/api/scheduled-tasks/", any(api::scheduled_tasks::entry))
        .route(
            "/api/scheduled-tasks/{*rest}",
            any(api::scheduled_tasks::entry),
        )
        // ── 软件更新（对照 server.mjs 749-773 行）──
        // Node 是 `path.startsWith('/api/update/')` 的前缀判定：命中后逐条比对，
        // 都不匹配则落到全局 404（不带 success 信封）。用 {*rest} 通配入口 +
        // dispatch 复刻这个结构（拆成独立路由会把「已注册路径 + 未注册方法」
        // 变成 405，与 Node 分叉）。
        // 注意：`/api/update`（没有尾斜杠）在 Node 里不命中前缀判定 → 全局 404，
        // 这里同样只注册 `{*rest}`（它要求至少一个非空段），行为一致。
        .route("/api/advertisements", get(api::advertisements::get))
        .route("/api/vouchers/active", get(api::vouchers::active))
        .route("/api/vouchers/claim", post(api::vouchers::claim))
        .route("/api/docs", get(api::docs::get))
        .route("/api/docs/refresh", post(api::docs::refresh))
        .route("/api/update/{*rest}", any(api::update::entry))
        // ── 切片 7 收尾时要知道的事 ─────────────────────────────
        // 管理 API 到此**全部就位**（切片 1-6 覆盖了 health/session/config/logs/
        // accounts/proxies/billing/chat/sanitize/auto-checkin/update），
        // 路由表不再有缺口。切片 7 只需处理打包收尾：
        //   ① 从 package.json / resources 里摘掉旧的 node 后端产物
        //      （server.cjs + node.exe 的随包分发），确认 tauri.conf.json 的
        //      resources 与 bundle 配置同步；
        //   ② 清掉本文件与 server/mod.rs 里的 `#![allow(dead_code)]` 抑制，
        //      按 warning 逐条处理遗留的未使用公共设施；
        //   ③ 版本号与 `.zcode/release-notes` 更新（安装包名与 asset 命名约定
        //      要与 update 的 pickInstaller 规则相符：带 setup 的 .exe 优先）。
        .layer(middleware::from_fn(require_api_key));

    if include_health {
        public = public.route("/health", get(api::health::handle));
    }

    // 静态托管：headless 走磁盘 `ui_dir`，桌面形态发布版走随壳内嵌的 `ui_assets`
    // （避免安装包里额外带第二份 `ui/`）。两者都未设置时网关未知路径保持纯 404。
    let ui_dir = state.ui_dir().cloned();
    let ui_assets = state.ui_assets().cloned();
    Router::new()
        .merge(public)
        .merge(protected)
        .fallback(move |request: Request| {
            let ui_dir = ui_dir.clone();
            let ui_assets = ui_assets.clone();
            async move {
                if ui_dir.is_none() && ui_assets.is_none() {
                    return not_found(request).await;
                }
                // 未登录打开面板首页 → 先去登录页（见 `panel_boot_redirect`）。
                // 必须排在出 index.html 之前：主界面一加载就会由 app.js 与各页面岛
                // 并发打出十几条 `/api/*`，未登录时它们全部 401，等于空跑一轮。
                if let Some(response) = panel_boot_redirect(&request) {
                    return response;
                }
                if let Some(dir) = ui_dir {
                    super::static_files::serve(request, dir).await
                } else if let Some(assets) = ui_assets {
                    super::static_files::serve_embedded(request, assets).await
                } else {
                    not_found(request).await
                }
            }
        })
        // 方法不匹配的兜底：Node 版没有 405 概念，一律落到 404 分支，
        // 所以这里把 405 也转成同样的 Not found 文案，保持行为一致
        .method_not_allowed_fallback(method_not_allowed)
        // 文本响应统一 gzip：面板的 islands 产物与首屏 /api/session 都是大块文本，
        // 不压会让远程打开面板等上几十秒（见 compression 模块头）。只挂管理面 ——
        // 网关面的 /v1/* 是 SSE 流，不能在这里压。
        .layer(middleware::from_fn(enforce_panel_ip_blacklist))
        .layer(middleware::from_fn(enforce_panel_safe_entry))
        .layer(middleware::from_fn(enforce_panel_ip_whitelist))
        .layer(middleware::from_fn(super::compression::gzip))
        .layer(middleware::from_fn_with_state(state.clone(), panel_drain_guard))
        // CORS 与 body 限制必须在最外层：404 与错误响应也要带 CORS 头
        .layer(middleware::from_fn(cors))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY_SIZE))
        .layer(middleware::from_fn(capture_inbound_request_id))
        .with_state(state)
}

fn parse_inference_limit(value: &std::ffi::OsStr) -> Result<usize, &'static str> {
    value.to_str()
        .and_then(|s| s.parse::<std::num::NonZeroUsize>().ok())
        .map(std::num::NonZeroUsize::get)
        .ok_or("AGENT2API_GATEWAY_MAX_BODY_BYTES must be a positive byte count; using unlimited")
}

/// 网关推理入口配置的上限；无效值按不限处理（启动时已记录日志）。
pub(crate) fn configured_inference_limit() -> Option<usize> {
    std::env::var_os("AGENT2API_GATEWAY_MAX_BODY_BYTES")
        .and_then(|value| parse_inference_limit(&value).ok())
}

fn inference_body_limit<S: Clone + Send + Sync + 'static>(
    routes: Router<S>,
    limit: Option<usize>,
) -> Router<S> {
    let Some(limit) = limit else {
        return routes.layer(axum::extract::DefaultBodyLimit::disable());
    };
    routes
        // 流已由外层包装，提取器无需再次包装。
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(middleware::from_fn(move |request: Request, next: Next| async move {
            use axum::RequestExt;
            if request.headers().get(header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .is_some_and(|length| length > limit as u64)
            {
                return StatusCode::PAYLOAD_TOO_LARGE.into_response();
            }
            // 同时约束直接读取 Request 的图片编辑入口。
            next.run(request.with_limited_body()).await
        }))
        .layer(axum::extract::DefaultBodyLimit::max(limit))
}

/// 网关面路由：`/v1/*`（模型探针 + 三条协议入口 + token 计数）与 `/health`。
///
/// 分端口形态下它单独监听主端口（`AGENT2API_PROXY_PORT`）—— 对外的
/// OpenAI 兼容端点，没有任何管理界面与管理 API；想收敛暴露面，防火墙 /
/// compose 只映射这个端口即可。同端口形态经 [`router`] 与管理面合并。
pub fn gateway_router(state: ServerState) -> Router {
    // /health（壳侧就绪探测与部署探活）与 /v1/models 免鉴权：
    // /v1/models 是只读探针，Node 版就不查 API Key —— OpenAI 客户端常在
    // 配置 key 之前先拉模型列表（README 也把 /v1/models 列在免鉴权探针里）。
    //
    // ── 为什么 /health 单独一个路由、且无条件带 CORS ────────────
    // 手机 APK 的「添加服务器」要先打一发 /health 确认地址填对了（见
    // mobile/src/pages/ServersPage.tsx）。APK 的页面 origin 是
    // `https://localhost`，这一发是跨源请求 —— 没有 `Access-Control-Allow-
    // Origin` 头时浏览器会把响应丢掉，前端只看到 fetch 失败，与「地址填错」
    // 无法区分。而 /health 本来就不鉴权、只回 `{"status":"ok"}`，给它加 CORS
    // 不暴露任何新东西；`/v1/models` 不同（它列模型清单），仍跟着
    // 「网关跨域访问」那个开关走。
    let health = Router::new()
        .route("/health", get(api::health::handle))
        .layer(middleware::from_fn(cors))
        .with_state(state.clone());

    let open = Router::new()
        .route("/v1/models", get(api::chat::list_models))
        .route("/claude-desktop/v1/models", get(api::chat::list_claude_desktop_models))
        .route("/hermes/v1/models", get(api::chat::list_hermes_models))
        .route("/v1beta/models", get(api::gemini::list_models))
        .route("/v1/quota", get(api::quota::quota))
        .route("/v1/images/files/{id}", get(api::images::download))
        // Ollama 兼容探针与模型元数据接口（免鉴权只读，带 Key 时按 KeyScope 过滤，与 /v1/models 同口径）
        .route("/api/version", get(api::ollama::version))
        .route("/api/tags", get(api::ollama::tags))
        .route("/api/ps", get(api::ollama::ps))
        .route("/api/show", post(api::ollama::show))
        // 工具服务的元数据与 REST 端点：GET 是免鉴权的服务说明；POST 由 handler
        // 自己校验网关 Key（与 /skill、/mcp 同一口径），所以放在不挂统一中间件的
        // 这一组 —— 放进 guarded 反而会被 `require_api_key` 的「/api/ 需面板会话
        // 或不受限 Key」判据挡住（工具服务不承载模型请求，Key 的模型白名单无关）。
        .route("/api/web-search", get(api::tool_runtime::api_metadata))
        .route("/skill/web-search", get(api::tool_runtime::skill_metadata))
        // 两条 REST 搜索端点不挂 `require_api_key`，所以三样东西要自己带：请求体
        // 上限、Key 校验、容量准入。Key 校验排在准入之外：无效 Key 的请求不取
        // 并发票、也不进排队（handler 自己的 Key 校验排在 `Bytes` 提取之后，等不到
        // 它）。准入与 /skill、/mcp 取同一张并发票。
        .merge(
            Router::new()
                .route("/api/web-search/search", post(api::tool_runtime::api_search))
                .route("/api/web-search/fetch", post(api::tool_runtime::api_fetch))
                .route_layer(middleware::from_fn_with_state(state.clone(), api::capacity_admission::admit))
                .route_layer(middleware::from_fn(api::tool_runtime::require_tool_key))
                .route_layer(axum::extract::DefaultBodyLimit::max(
                    api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                )),
        )
        .with_state(state.clone());
    // 三条协议入口 + Anthropic 的 token 计数端点：都查 API Key。
    // 与 chat/completions 完全同构：都走同一套转发链路，差异只在出入口的
    // 协议翻译（见 api::protocol 与 core::protocol 的模块头）。它们**就是**
    // 对话入口而不是管理 API —— 客户端的 base_url 换成 /v1 即可直接用。
    // count_tokens：Claude Code 在网关模式下会探它做上下文预算，上游没有
    // 对应能力，这里给带 `estimated: true` 的估算（见该函数说明）—— 给 404
    // 会让客户端按「网关不支持」处理，比一个粗略数字更糟。
    let inference = Router::new()
        .route("/v1/chat/completions", post(api::chat::chat_completions))
        .route("/openai/v1/chat/completions", post(api::chat::chat_completions))
        .route("/hermes/v1/chat/completions", post(api::chat::chat_completions))
        .route("/api/chat", post(api::ollama::chat))
        // GET 是 Responses 的 WebSocket 传输（Codex 会先试 wss），POST 仍是
        // 普通 HTTP 流式入口；两者共用同一套协议与转发链路。
        .route(
            "/v1/responses",
            get(api::responses_ws::responses_ws).post(api::protocol::responses_endpoint),
        )
        .route("/hermes/v1/responses", post(api::protocol::responses_endpoint))
        .route("/v1/messages", post(api::protocol::messages_endpoint))
        .route("/claude-desktop/v1/messages", post(api::protocol::claude_desktop_messages_endpoint))
        .route("/hermes/v1/messages", post(api::protocol::messages_endpoint))
        // GET /v1beta/models/{*spec} 与 POST /v1beta/models/{*spec} 共享同一通配路径，
        // 必须登记在同一个 Router 的同一条 route 上避免 matchit 合并冲突；
        // GET 在 require_api_key 中免拦截，由 get_model 自行做可选 KeyScope 鉴权。
        .route(
            "/v1beta/models/{*spec}",
            get(api::gemini::get_model).post(api::gemini::dispatch_model_action),
        )
        // count_tokens 与下面的工具端点不转发上游：请求体多大没有谁替它们表达，
        // 各自在路由上挂明确上限。这一层比函数末尾的 disable 更靠近 handler，
        // 按 axum 的扩展覆盖规则（内层后写胜出）生效；对话入口保持不设上限。
        .route(
            "/v1/messages/count_tokens",
            post(api::chat::count_tokens)
                .route_layer(axum::extract::DefaultBodyLimit::max(api::chat::MAX_COUNT_TOKENS_BYTES)),
        )
        .route(
            "/claude-desktop/v1/messages/count_tokens",
            post(api::chat::count_tokens)
                .route_layer(axum::extract::DefaultBodyLimit::max(api::chat::MAX_COUNT_TOKENS_BYTES)),
        )
        .route(
            "/hermes/v1/messages/count_tokens",
            post(api::chat::count_tokens)
                .route_layer(axum::extract::DefaultBodyLimit::max(api::chat::MAX_COUNT_TOKENS_BYTES)),
        )
        .route("/v1/images/generations", post(api::images::generations))
        .route("/v1/images/edits", post(api::images::edits))
        .route("/v1/embeddings", post(api::embeddings::create))
        .route("/v1/audio/speech", post(api::tts::create))
        .route("/v1/audio/transcriptions", post(api::transcriptions::create))
        .route("/v1/rerank", post(api::rerank::create))
        .route("/v1/decisions", post(api::decisions::create_decisions))
        .route("/v1/systemone", post(api::decisions::create_systemone));
    let limit = std::env::var_os("AGENT2API_GATEWAY_MAX_BODY_BYTES").and_then(|value| {
        parse_inference_limit(&value)
            .inspect_err(|message| logging::log("[HTTP]", message))
            .ok()
    });
    let guarded = inference_body_limit(inference, limit)
        // 工具服务的既有协议入口：/skill 与 /mcp 不在 /v1 也不在 /api 下，
        // `require_api_key` 对它们不做任何判定（见该中间件的分支），所以鉴权
        // 必须由 handler 自己做 —— 这正是 `api::tool_runtime` 的做法。
        .route(
            "/skill/web-search/search",
            post(api::tool_runtime::skill_search)
                .route_layer(axum::extract::DefaultBodyLimit::max(
                    api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                )),
        )
        .route(
            "/skill/web-search/fetch",
            post(api::tool_runtime::skill_fetch)
                .route_layer(axum::extract::DefaultBodyLimit::max(
                    api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                )),
        )
        .route(
            "/mcp/web-search",
            post(api::tool_runtime::mcp_web_search)
                .route_layer(axum::extract::DefaultBodyLimit::max(
                    api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                ))
                .get(api::tool_runtime::mcp_unsupported),
        )
        .route(
            "/mcp/vision",
            post(api::tool_runtime::mcp_vision)
                .route_layer(axum::extract::DefaultBodyLimit::max(
                    api::tool_runtime::MAX_VISION_REQUEST_BYTES,
                ))
                .get(api::tool_runtime::mcp_unsupported),
        )
        .route("/mcp/image-generation", post(api::tool_runtime::mcp_image_generation)
            .get(api::tool_runtime::mcp_unsupported).delete(api::tool_runtime::mcp_unsupported))
        .route("/mcp/image-generation/files/{id}", get(api::tool_images::download))
        .layer(middleware::from_fn_with_state(state.clone(), api::capacity_admission::admit))
        .layer(middleware::from_fn(require_api_key))
        .with_state(state);
    health.merge(open.merge(guarded))
        .layer(middleware::from_fn(enforce_gateway_ip_blacklist))
        .layer(middleware::from_fn(enforce_gateway_ip_whitelist))
        // CORS 挂在最外层：预检、404 与错误响应都要带上 CORS 头（同面板路由的口径）。
        // 只在设置里打开「网关跨域访问」后生效 —— 见 cors_gateway 的说明。
        // /health 自己那层无条件 CORS 在内侧，不受这个开关影响（见上面的说明）。
        .layer(middleware::from_fn(cors_gateway))
        // 网关面必须显式 disable：axum 对没挂 DefaultBodyLimit 层的路由兜底
        // 2MB（axum-core Request::with_limited_body），长上下文 + base64 图片
        // 的大请求体会被先拒成 413，客户端重试原样请求体只会白打转。这里的
        // disable 在合并形态下也压得过面板路由外层的 max —— 扩展是逐层 insert，
        // 内层后写覆盖外层先写。上限交给上游自己表达；没有上游可问的那几条
        // （count_tokens、工具端点）在各自的路由上挂了明确上限，同一条规则让
        // 它们压得过这里的 disable。推理入口可单独设置上限。
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(middleware::from_fn(capture_inbound_request_id))
}

/// 未匹配路由：文案照抄 Node 版 `Not found: <METHOD> <path>`。
/// 注意用 errors::not_found_response 而非 GatewayError —— Node 版 404 没有 type 字段。
async fn not_found(request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    logging::verbose("[HTTP]", &format!("← 404 {method} {path}"));
    if path.starts_with("/v1beta/") {
        return api::gemini::gemini_error_response(&errors::GatewayError::with_status(
            404,
            format!("Not found: {method} {path}"),
        ));
    }
    errors::not_found_response(&method, &path)
}

/// 方法不匹配（例如 GET /api/config 之外的方法落到已注册路径上）：
/// Node 版会走 404 分支，这里保持同样文案。
async fn method_not_allowed(request: Request) -> Response {
    not_found(request).await
}

async fn panel_drain_guard(
    axum::extract::State(state): axum::extract::State<ServerState>,
    request: Request,
    next: Next,
) -> Response {
    if state.panel_events_stop.is_cancelled() {
        return errors::management_error(503, "网关正在关闭，请稍后重试");
    }
    tokio::select! {
        biased;
        _ = state.drain_cutoff.cancelled() => {
            errors::management_error(503, "网关正在关闭，已中断未完成操作")
        }
        response = next.run(request) => response,
    }
}

/// 日志观测与探活路径：调试模式下仅写控制台，不写入 `logs` 表，
/// 防止查看日志页自身不断产生 debug 记录、打废日志缓存并触发实时推送自激循环。
fn is_self_observability_path(path: &str) -> bool {
    path == "/health"
        || path == "/api/logs"
        || path.starts_with("/api/logs/")
        || path == "/api/panel/events"
}

/// CORS 中间件。
///
/// 直接操作响应头而不是用 tower-http 的 CorsLayer：Node 版是在**每个**响应上
/// 无条件下发这三个头（包括 404、错误、SSE），用中间件逐字复刻最稳，
/// 也避免为了这一件事引入 tower-http。
async fn cors(request: Request, next: Next) -> Response {
    // 预检直接 204，不进业务逻辑（对应 Node 版 `if (req.method === 'OPTIONS')`）
    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        attach_cors(response.headers_mut());
        return response;
    }

    let path = request.uri().path().to_string();
    let method = request.method().as_str().to_string();
    // 详细模式下记录每个入站请求（对应 Node 版 `if (opts.verbose && !path.startsWith('/v1/'))`）
    if logging::is_verbose()
        && !path.starts_with("/v1/")
        && !path.starts_with("/v1beta/")
        && !path.starts_with("/claude-desktop/v1/")
        && !path.starts_with("/hermes/v1/")
    {
        let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
        let line = format!("← {method} {path}{query}");
        if is_self_observability_path(&path) {
            logging::console_line("[HTTP]", &line);
        } else {
            logging::verbose("[HTTP]", &line);
        }
    }

    let mut response = next.run(request).await;
    attach_cors(response.headers_mut());
    response
}

/// 网关面（`/v1/*`）的 CORS 中间件：只有设置页把「网关跨域访问」打开后才生效。
///
/// ── 为什么网关面要单独一个中间件 ─────────────────────────────
/// [`cors`] 挂在 [`panel_router`] 里，而 axum 的 `Router::layer` **只作用于调用它
/// 时已经存在的路由**：`router()` 是 `panel_router().merge(gateway_router())`，
/// 合并进来的 `/v1/*` 拿不到面板那一层 —— 于是网关面从来不应答预检，浏览器客户端
/// 的 OPTIONS 会落到 API Key 中间件上被 401 拒掉（预检按规范不携带
/// `Authorization` 头），页面侧只看到「无法连接 API」。这里把同一套 CORS 行为
/// 补给网关面，但**按开关**（默认关，见 `config::KEY_CORS_ENABLED`）：网关面是
/// 真正转发上游、消耗额度的那一面，`*` 不该无条件开着。
///
/// 关着时什么都不做（连 OPTIONS 也不拦）：行为与修复前逐字一致 —— 预检照旧落到
/// 鉴权上被拒。这就是「默认关」的含义。
async fn cors_gateway(request: Request, next: Next) -> Response {
    // 走轻量读取：这条判定在每个 /v1 请求上跑一次，不值得克隆整份配置（见
    // `config::cors_enabled` 的说明）
    if !crate::server::config::cors_enabled() {
        return next.run(request).await;
    }
    cors(request, next).await
}

async fn capture_inbound_request_id(request: Request, next: Next) -> Response {
    let headers = request.headers().clone();
    scope_downstream_request_id_from_headers(&headers, next.run(request)).await
}

/// 未登录打开面板首页时，先送去登录页（`None` = 照常出静态文件）。
///
/// ── 为什么要在服务端拦 ──────────────────────────────────────
/// 静态托管在鉴权中间件**之外**（面板页面本身不该要凭证，否则登录页也拿不到），
/// 于是浏览器打开 `/` 时先拿到 index.html，主界面随即由 app.js（`refresh()`）
/// 与各页面岛（挂载即 load）并发打出十几条 `/api/*` —— 未登录时全部 401。
/// 那批请求对用户毫无用处（页面下一秒就被 web_shim 的 401 分支带去 /login），
/// 只是把「面板会话无效」刷满日志、顶起侧栏的未读错误徽标。
///
/// ── 为什么用 302 + 一个查询标记，而不是单纯判会话 ──────────
/// 中转环境（fnOS docker 管理页这类）里会话靠 localStorage 里的
/// `x-panel-token` 请求头传递 —— 而浏览器**顶层导航**（地址栏回车、刷新、
/// `location.href`）不可能带自定义头。只按 `session_valid` 判的话：登录成功 →
/// 跳 `/`（不带头的导航）→ 服务端判未登录 → 302 回 `/login` → 登录页发现
/// 「已登录」→ 又跳 `/` …… 无限循环，而用户在每一步看到的都是正常页面。
///
/// 所以放行条件是「会话有效 **或** 这一跳已经是从登录页转过来的」
/// （`?from=login`）。带标记时照常出 index.html，页面里的 API 请求会带
/// 正确的头（shim 从 localStorage 取），由它自己判真正是否登录。
/// 这个标记是**一次性**的：登录页跳过来时自己带上，服务端不记任何状态 ——
/// 恶意方带这个参数只是拿到一张 index.html，`/api/*` 的准入一步都没放松。
fn panel_boot_redirect(request: &Request) -> Option<Response> {
    // 只拦面板首页本身：静态资源（app.js / ui.css / i18n/*）与登录页必须照常出，
    // 否则登录页会白屏，首页也永远加载不完。
    //
    // `/m` 与 `/m.html` 是手机端入口，同一道闸门同样适用 —— 未登录时先回登录页，
    // 而不是先出一屏会全部 401 的空壳。桌面版与手机版的分流完全交由浏览器按真实
    // 屏幕尺寸自适应决定（见 index.html / login.html / m.html），服务端不按 UA 猜设备，
    // 避免折叠屏、平板、窄屏窗口或伪装 UA 时出现误判或跳转循环。
    let path = request.uri().path();
    let is_mobile = path == "/m" || path == "/m.html";
    if path != "/" && path != "/index.html" && !is_mobile {
        return None;
    }
    // 只拦浏览器的页面导航：GET/HEAD。脚本化的探测（curl、健康检查）不在此列。
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return None;
    }
    if !crate::server::access::panel_auth_enabled() {
        return None;
    }
    if crate::server::access::session_valid(request.headers()) {
        return None;
    }
    // 刚从登录页转过来：放行这一趟（防中转环境的跳转循环）
    let query = request.uri().query().unwrap_or("");
    let from_login = query.split('&').any(|pair| pair == "from=login");
    if from_login {
        return None;
    }
    let query_view = query_param(query, "view");
    // 302（不是 301）：浏览器不缓存这次判定 —— 登录之后同一个地址必须立刻能进面板。
    // 手机端带上 `next=/m`，显式 `?view=desktop` 带上 `next=/`，其余留给登录页按屏幕尺寸自适应。
    let location = if is_mobile || query_view.as_deref() == Some("mobile") {
        "/login?next=%2Fm"
    } else if query_view.as_deref() == Some("desktop") {
        "/login?next=%2F"
    } else {
        "/login"
    };
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    Some(response)
}

/// 写入三个 CORS 头 + 一个 Private Network Access 许可（值固定，不会失败；
/// 失败时静默跳过而不是 panic）
fn attach_cors(headers: &mut axum::http::HeaderMap) {
    if let Ok(value) = HeaderValue::from_str("*") {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    }
    if let Ok(value) = HeaderValue::from_str(CORS_METHODS) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, value);
    }
    if let Ok(value) = HeaderValue::from_str(CORS_HEADERS) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, value);
    }
    // Private Network Access（Chromium 的「页面打私有网络要先拿到许可」草案）：
    // 桌面壳的页面 origin 是自定义协议（`http://tauri.localhost`），从它 fetch 到
    // `http://127.0.0.1:{port}` 会被 WebView2 判为 private network request，
    // 没有这个头时请求会被浏览器拦下 —— 页面侧看到的只是一句
    // `TypeError: Failed to fetch`，什么原因都查不到。多回这一个头对非浏览器
    // 客户端是空操作（它们不读 CORS 头），对已经在放行的面板路由也不收紧
    // 任何东西 —— 这条路由的暴露面由上面的 `*` 决定，与这个头无关。
    if let Ok(value) = HeaderValue::from_str("true") {
        headers.insert(
            axum::http::HeaderName::from_static("access-control-allow-private-network"),
            value,
        );
    }
}

/// 管理面路径判定：覆盖全部 `/api/*` 与 `/auth/*`（防止 `/auth/login`、`/auth/logout` 漏校验）。
pub(crate) fn is_management_path(path: &str) -> bool {
    path.starts_with("/api/") || path.starts_with("/auth/")
}

/// 即使开启 `allowApiKeyManagement`，仍硬性要求管理员会话的高危管理路径。
pub(crate) fn is_high_risk_management_path(path: &str) -> bool {
    matches!(
        path,
        "/api/panel/change-password"
            | "/api/panel/change-username"
            | "/api/panel/api-key-management"
            | "/api/panel/oauth/settings"
            | "/api/panel/oauth/bind-url"
            | "/api/panel/ip-whitelist"
            | "/api/panel/ip-blacklist"
            | "/api/panel/safe-entry"
    ) || path.starts_with("/api/panel/ip-whitelist/")
        || path.starts_with("/api/panel/ip-blacklist/")
}

/// 管理面鉴权判定结果（供 `require_api_key` 与 SSE `panel_events::authorized` 共用）。
pub(crate) enum ManagementAuthDecision {
    AllowSession,
    AllowApiKey(Box<api::model_access::ModelAccess>),
    AllowAnonymous,
    DenyForbidden {
        code: &'static str,
        message: &'static str,
    },
    DenyLoginRequired,
    DenyUnauthorized,
}

pub(crate) fn check_management_auth(headers: &HeaderMap, path: &str) -> ManagementAuthDecision {
    let panel_session = crate::server::access::session_valid(headers);
    let model_access = api::model_access::authenticate(headers, "").ok();
    let is_restricted = model_access.as_ref().is_some_and(|access| {
        access
            .scope
            .as_ref()
            .is_some_and(crate::server::core::key_scope::KeyScope::is_restricted)
    });
    let is_model_ep = api::model_access::is_model_endpoint(path);
    let panel_auth = crate::server::access::panel_auth_enabled();

    if panel_auth && is_management_path(path) {
        if panel_session {
            return ManagementAuthDecision::AllowSession;
        }
        if let Some(access) = model_access {
            if is_model_ep {
                return ManagementAuthDecision::AllowApiKey(Box::new(access));
            }
            if is_restricted {
                return ManagementAuthDecision::DenyForbidden {
                    code: "management_access_denied",
                    message: "受限 API Key 不能访问管理接口，请使用管理员会话登录",
                };
            }
            if !crate::server::config::allow_api_key_management() {
                return ManagementAuthDecision::DenyForbidden {
                    code: "api_key_management_disabled",
                    message: "已启用管理员登录且未允许 API Key 访问管理接口，请使用管理员账号登录，或在「设置 → 安全 → 管理接口访问控制」中开启",
                };
            }
            if is_high_risk_management_path(path) {
                return ManagementAuthDecision::DenyForbidden {
                    code: "admin_session_required",
                    message: "此安全敏感设置仅允许管理员会话操作，请使用管理员账号登录",
                };
            }
            return ManagementAuthDecision::AllowApiKey(Box::new(access));
        }
        return ManagementAuthDecision::DenyLoginRequired;
    }

    // 未注册闸门（headless 专属）：移除 `/api/panel/` 例外，登录/注册/状态等边界接口均已在 public 路由组登记。
    if !panel_auth && crate::server::access::panel_gate() && is_management_path(path) {
        if crate::server::access::local_session_valid(headers) {
            return ManagementAuthDecision::AllowSession;
        }
        if let Some(access) = model_access {
            if !is_model_ep && is_restricted {
                return ManagementAuthDecision::DenyForbidden {
                    code: "management_access_denied",
                    message: "受限 API Key 不能访问管理接口，请使用管理员会话登录",
                };
            }
            return ManagementAuthDecision::AllowApiKey(Box::new(access));
        }
        return ManagementAuthDecision::DenyLoginRequired;
    }

    if panel_session {
        return ManagementAuthDecision::AllowSession;
    }
    if let Some(access) = &model_access {
        if is_restricted && !is_model_ep {
            return ManagementAuthDecision::DenyForbidden {
                code: "management_access_denied",
                message: "受限 API Key 不能访问管理接口，请使用管理员会话登录",
            };
        }
    }
    if crate::server::config::current().active_api_keys().is_empty() {
        return ManagementAuthDecision::AllowAnonymous;
    }
    if let Some(access) = model_access {
        return ManagementAuthDecision::AllowApiKey(Box::new(access));
    }
    ManagementAuthDecision::DenyUnauthorized
}

/// 供网关路由记录 API Key 认证成功/401 失败防爆破（绝不记录 403/429）。
pub(crate) fn record_gateway_auth_outcome(
    headers: &HeaderMap,
    extensions: &axum::http::Extensions,
    result: &Result<api::model_access::ModelAccess, errors::GatewayError>,
) {
    let Some(ip) = crate::server::trusted_proxies::peer_from_extensions(extensions)
        .map(|addr| crate::server::trusted_proxies::resolve_client_ip(addr, headers))
    else {
        return;
    };
    match result {
        Ok(_) => crate::server::access::ip_blacklist::clear_gateway_auth_failures(ip),
        Err(error) if error.http_status() == StatusCode::UNAUTHORIZED => {
            crate::server::access::ip_blacklist::record_gateway_auth_failure(ip);
        }
        Err(_) => {}
    }
}

/// 模型调用必须携带有效网关 Key，管理员会话不能代替模型鉴权。
/// 管理接口另认可管理员会话；受限 Key 没有管理权限。
/// `/v1/models` 是独立的只读探针：不带 Key 可读取，携带 Key 时必须有效。
async fn require_api_key(mut request: Request, next: Next) -> Response {
    let client_ip_addr = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .copied()
        .map(|axum::extract::ConnectInfo(addr)| {
            crate::server::trusted_proxies::resolve_client_ip(addr, request.headers())
        });
    if let Some(ip) = client_ip_addr {
        request
            .extensions_mut()
            .insert(crate::server::request_stats::RequestClientIp(ip.to_string()));
    }
    let path = request.uri().path().to_string();
    if path.starts_with("/v1/")
        || path.starts_with("/claude-desktop/v1/")
        || path.starts_with("/hermes/v1/")
        || path == "/api/chat"
        || path == "/openai/v1/chat/completions"
    {
        // `GET /v1/responses` 是 WebSocket 握手入口（或返回 426 的普通探针），
        // 握手阶段只验 Key 有效性，不预占单次调用的用量租约；每轮真实
        // `response.create` 对话由 `responses_ws` 逐轮执行 `authenticate_call`。
        let is_responses_ws_handshake =
            path == "/v1/responses" && *request.method() == Method::GET;
        let auth_result = if path == "/v1/messages/count_tokens"
            || path == "/claude-desktop/v1/messages/count_tokens"
            || path == "/hermes/v1/messages/count_tokens"
            || is_responses_ws_handshake
        {
            api::model_access::authenticate(request.headers(), "")
        } else {
            api::model_access::authenticate_call(request.headers(), "")
        };
        if let Some(ip) = client_ip_addr {
            match &auth_result {
                Ok(_) => crate::server::access::ip_blacklist::clear_gateway_auth_failures(ip),
                Err(error) if error.http_status() == StatusCode::UNAUTHORIZED => {
                    crate::server::access::ip_blacklist::record_gateway_auth_failure(ip);
                }
                Err(_) => {}
            }
        }
        let access = match auth_result {
            Ok(access) => access,
            Err(error) => return error.payload_response(),
        };
        request.extensions_mut().insert(access.source.api_key);
        if let Some(source) = access.key_source { request.extensions_mut().insert(source); }
        if let Some(lease) = access.usage_lease { request.extensions_mut().insert(lease); }
        if let Some(scope) = access.scope {
            crate::server::core::key_scope::attach(&mut request, scope);
        }
        return next.run(request).await;
    }
    if path.starts_with("/v1beta/") {
        if *request.method() == Method::GET {
            return next.run(request).await;
        }
        let is_generate_call = *request.method() == Method::POST
            && (path.ends_with(":generateContent")
                || path.ends_with(":streamGenerateContent")
                || path.ends_with("%3AgenerateContent")
                || path.ends_with("%3agenerateContent")
                || path.ends_with("%3AstreamGenerateContent")
                || path.ends_with("%3astreamGenerateContent"));
        let query = request.uri().query();
        let auth_result = if is_generate_call {
            api::model_access::authenticate_gemini_call(request.headers(), query, "")
        } else {
            api::model_access::authenticate_gemini(request.headers(), query, "")
        };
        if let Some(ip) = client_ip_addr {
            match &auth_result {
                Ok(_) => crate::server::access::ip_blacklist::clear_gateway_auth_failures(ip),
                Err(error) if error.http_status() == StatusCode::UNAUTHORIZED => {
                    crate::server::access::ip_blacklist::record_gateway_auth_failure(ip);
                }
                Err(_) => {}
            }
        }
        let access = match auth_result {
            Ok(access) => access,
            Err(error) => return api::gemini::gemini_error_response(&error),
        };
        request.extensions_mut().insert(access.source.api_key);
        if let Some(source) = access.key_source { request.extensions_mut().insert(source); }
        if let Some(lease) = access.usage_lease { request.extensions_mut().insert(lease); }
        if let Some(scope) = access.scope {
            crate::server::core::key_scope::attach(&mut request, scope);
        }
        return next.run(request).await;
    }

    match check_management_auth(request.headers(), &path) {
        ManagementAuthDecision::AllowSession => next.run(request).await,
        ManagementAuthDecision::AllowAnonymous => {
            request.extensions_mut().insert(crate::server::request_stats::ApiKeyIdentity {
                source: "none".to_string(),
                ..Default::default()
            });
            next.run(request).await
        }
        ManagementAuthDecision::AllowApiKey(access) => {
            request.extensions_mut().insert(access.source.api_key);
            if let Some(source) = access.key_source { request.extensions_mut().insert(source); }
            if let Some(scope) = access.scope {
                crate::server::core::key_scope::attach(&mut request, scope);
            }
            next.run(request).await
        }
        ManagementAuthDecision::DenyForbidden { code, message } => {
            errors::GatewayError::with_status(403, message)
                .with_code(code)
                .payload_response()
        }
        ManagementAuthDecision::DenyLoginRequired => {
            let live_refresh = crate::server::access::has_live_refresh(request.headers());
            if crate::server::access::panel_auth_enabled() {
                crate::server::access::diagnostics::log_rejection(
                    request.headers(), request.method(), &path, live_refresh,
                );
            }
            errors::panel_login_required_response_with_refresh_state(live_refresh)
        }
        ManagementAuthDecision::DenyUnauthorized => {
            let method = request.method().as_str().to_string();
            logging::log("[Security]", &format!("❌ 拒绝未授权的请求: {method} {path}"));
            errors::unauthorized_response()
        }
    }
}

/// 面板路由的全局 IP 白名单拦截（排在黑名单与鉴权之前，永远放行 `/health` 与本机桌面壳会话）。
async fn enforce_panel_ip_whitelist(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path != "/health" && !crate::server::access::local_session_valid(request.headers()) {
        if let Some(axum::extract::ConnectInfo(addr)) =
            request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        {
            let client_ip =
                crate::server::trusted_proxies::resolve_client_ip(*addr, request.headers());
            if !crate::server::access::ip_whitelist::is_allowed(client_ip, false) {
                crate::server::access::ip_whitelist::log_blocked(client_ip, path, false);
                let message = format!("当前 IP（{client_ip}）不在允许访问的白名单中");
                if is_management_path(path) {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({
                            "success": false,
                            "code": "ip_not_whitelisted",
                            "error": message,
                        })),
                    )
                        .into_response();
                }
                return (
                    StatusCode::FORBIDDEN,
                    [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                    message,
                )
                    .into_response();
            }
        }
    }
    next.run(request).await
}

/// 网关路由的全局 IP 白名单拦截（排在黑名单与鉴权之前，永远放行 `/health`，不写 `request_stats`）。
async fn enforce_gateway_ip_whitelist(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path != "/health" {
        if let Some(axum::extract::ConnectInfo(addr)) =
            request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        {
            let client_ip =
                crate::server::trusted_proxies::resolve_client_ip(*addr, request.headers());
            if !crate::server::access::ip_whitelist::is_allowed(client_ip, true) {
                crate::server::access::ip_whitelist::log_blocked(client_ip, path, true);
                let error = errors::GatewayError::with_status(
                    403,
                    format!("当前 IP（{client_ip}）不在允许访问的白名单中"),
                )
                .with_code("ip_not_whitelisted");
                if path.starts_with("/v1beta/") {
                    return api::gemini::gemini_error_response(&error);
                }
                return error.payload_response();
            }
        }
    }
    next.run(request).await
}

fn is_safe_entry_callback_path(path: &str) -> bool {
    matches!(
        path,
        "/health"
            | "/api/panel/oauth/callback"
            | "/api/session/login/wasm-callback"
            | "/api/session/login/remote-callback"
            | "/api/session/login/kuku/complete"
            | "/api/session/login/orcaterm/complete"
            | "/auth/callback"
            | "/auth/callback-accio"
            | "/oauth-callback"
    ) || path.starts_with("/api/session/login/wasm-callback/")
}

fn safe_entry_not_found() -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "404 Not Found",
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    response
}

/// 面板路由的登录安全入口门禁（位于 IP 白名单之后、IP 黑名单与路由处理之前）。
/// 启用后未通过安全入口且未持有有效会话/通行凭证的请求一律返回中性 404，不触发登录校验与日志刷屏。
async fn enforce_panel_safe_entry(request: Request, next: Next) -> Response {
    use crate::server::access::{self, safe_entry};

    if !safe_entry::is_active() {
        return next.run(request).await;
    }

    let path = request.uri().path();
    let method = request.method();

    if matches!(*method, Method::GET | Method::HEAD) {
        if let Some((nav, set_cookie)) = safe_entry::match_entry_request(path) {
            let logged_in = access::session_valid(request.headers());
            let query = request.uri().query().unwrap_or("");
            let query_next = query_param(query, "next");
            let query_view = query_param(query, "view");
            let wants_mobile = nav == safe_entry::EntryNavigation::Mobile
                || query_next.as_deref() == Some("/m")
                || query_view.as_deref() == Some("mobile");
            let wants_desktop = query_next.as_deref() == Some("/")
                || query_view.as_deref() == Some("desktop");
            let location = if wants_mobile {
                if logged_in { "/m" } else { "/login?next=%2Fm" }
            } else if nav == safe_entry::EntryNavigation::Login {
                if wants_desktop { "/login?next=%2F" } else { "/login" }
            } else if logged_in {
                "/"
            } else if wants_desktop {
                "/login?next=%2F"
            } else {
                "/login"
            };
            let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            );
            if let Ok(cookie_val) = HeaderValue::from_str(&set_cookie) {
                response.headers_mut().append(header::SET_COOKIE, cookie_val);
            }
            return response;
        }
    }

    if is_safe_entry_callback_path(path)
        || access::local_session_valid(request.headers())
        || access::session_valid(request.headers())
    {
        return next.run(request).await;
    }

    if matches!(path, "/api/panel/refresh" | "/api/panel/logout")
        && access::has_live_refresh(request.headers())
    {
        return next.run(request).await;
    }

    if !path.starts_with("/api/panel/")
        && is_management_path(path)
        && (!access::panel_auth_enabled() || crate::server::config::allow_api_key_management())
        && api::model_access::authenticate(request.headers(), "").is_ok()
    {
        return next.run(request).await;
    }

    if safe_entry::has_valid_pass(
        request.headers(),
        request.uri().query(),
        path == "/api/panel/turnstile" || path.starts_with("/api/plugin-captcha/frame/"),
    ) {
        return next.run(request).await;
    }

    safe_entry_not_found()
}

/// 面板路由的 IP 黑名单结构化 429 响应：供前端全屏封禁遮罩展示倒计时、原因与来源 IP。
pub(crate) fn panel_ip_blocked_response(
    blocked: &crate::server::access::ip_blacklist::BlockedInfo,
    message: &str,
) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "success": false,
            "code": "ip_blacklisted",
            "error": message,
            "blocked": crate::server::access::ip_blacklist::blocked_detail_json(blocked),
        })),
    )
        .into_response()
}

/// 面板路由的 IP 黑名单拦截：仅作用于 `/api/*` 与 `/auth/login`、`/auth/logout`（不拦 `/auth/callback*`、
/// 本机桌面壳会话、登录页探活/品牌与自带拦截通知的 `/api/panel/login`）。
async fn enforce_panel_ip_blacklist(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let covered = (path.starts_with("/api/")
        && path != "/api/panel/login"
        && path != "/api/panel/status"
        && path != "/api/panel/branding"
        && path != "/api/panel/branding/logo"
        && path != "/api/panel/cookie-probe")
        || path == "/auth/login"
        || path == "/auth/logout";
    if covered && !crate::server::access::local_session_valid(request.headers()) {
        if let Some(axum::extract::ConnectInfo(addr)) =
            request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        {
            let client_ip =
                crate::server::trusted_proxies::resolve_client_ip(*addr, request.headers());
            if let Some(blocked) = crate::server::access::ip_blacklist::check_blocked(client_ip, false) {
                // 规则 2：自动防爆破触发的封禁不反锁已正常登录的管理员会话（含持有有效续期凭证的刷新/退出）；
                // 未登录访客与管理员手动封禁的 IP 仍立即拦截。
                let exempt_authenticated_admin =
                    blocked.source == crate::server::access::ip_blacklist::IpBanSource::Auto
                        && (crate::server::access::session_valid(request.headers())
                            || (matches!(path, "/api/panel/refresh" | "/api/panel/logout")
                                && crate::server::access::has_live_refresh(request.headers())));
                if !exempt_authenticated_admin {
                    let message =
                        crate::server::access::ip_blacklist::format_blocked_message(&blocked);
                    logging::log(
                        "[Security]",
                        &format!("🚫 已拦截黑名单 IP 访问管理接口：{client_ip} {path}"),
                    );
                    return panel_ip_blocked_response(&blocked, &message);
                }
            }
        }
    }
    next.run(request).await
}

/// 网关路由（`/v1/*` 等）的 IP 黑名单拦截：仅在黑名单范围配置为 `all` 时生效。
async fn enforce_gateway_ip_blacklist(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path != "/health" {
        if let Some(axum::extract::ConnectInfo(addr)) =
            request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        {
            let client_ip =
                crate::server::trusted_proxies::resolve_client_ip(*addr, request.headers());
            if let Some(blocked) = crate::server::access::ip_blacklist::check_blocked(client_ip, true) {
                let message = crate::server::access::ip_blacklist::format_blocked_message(&blocked);
                logging::log("[Security]", &format!("🚫 已拦截黑名单 IP 访问网关接口：{client_ip} {path}"));
                return errors::GatewayError::with_status(429, message)
                    .with_code("ip_blacklisted")
                    .payload_response();
            }
        }
    }
    next.run(request).await
}

/// 去掉 `Bearer ` 前缀（大小写不敏感，`\s+` 至少一个空白）。
/// 不匹配时**原样返回**整个字符串 —— 与 Node 的 `String.replace` 语义一致。
pub(crate) fn strip_bearer_prefix(value: &str) -> &str {
    const PREFIX: &str = "bearer";
    if value.len() < PREFIX.len() {
        return value;
    }
    let Some(head) = value.get(..PREFIX.len()) else {
        return value;
    };
    let rest = &value[PREFIX.len()..];
    if !head.eq_ignore_ascii_case(PREFIX) {
        return value;
    }
    // `\s+` 要求至少一个空白字符，"BearerX" 不匹配、应原样返回
    let trimmed = rest.trim_start();
    if trimmed.len() == rest.len() {
        return value;
    }
    trimmed
}

/// 裸 JSON 响应（不带信封）：/health 与 OpenAI 风格错误 body 用它。
/// Node 版对这两种响应就是直接发对象，不是 `{success,data}`。
pub fn raw_json(data: Value) -> Response {
    Json(data).into_response()
}

/// 管理 API 的成功信封：`{ success: true, data: ... }`。
/// 所有 /api/* 路由都用它，保证与 Node 版 sendJson 的形状一致。
pub fn ok_json(data: Value) -> Response {
    Json(json!({ "success": true, "data": data })).into_response()
}

/// 零堆拷贝地流式计算 JSON 对象的 SHA-256（供会话/路由快照版本校验复用）。
pub(crate) fn sha256_json_hex(prefix: &[u8], value: &Value) -> String {
    use sha2::{Digest, Sha256};

    struct HashWriter(Sha256);
    impl std::io::Write for HashWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = HashWriter(Sha256::new());
    if !prefix.is_empty() {
        writer.0.update(prefix);
    }
    let _ = serde_json::to_writer(&mut writer, value);
    format!("{:x}", writer.0.finalize())
}

/// 管理 API 的不带 data 的成功响应：`{ success: true }`
pub fn ok_empty() -> Response {
    Json(json!({ "success": true })).into_response()
}

/// 解析 JSON 请求体；空 body 视为 `{}`（对应 Node 版
/// `JSON.parse((await readRawBody(req)).toString('utf8') || '{}')`）。
pub fn parse_body(bytes: &[u8]) -> Result<Value, errors::GatewayError> {
    let text = String::from_utf8_lossy(bytes).trim().to_string();
    if text.is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str(&text)
        .map_err(|error| errors::GatewayError::bad_request(format!("请求体不是合法 JSON: {error}")))
}

/// 从原始查询串里取一个参数（先按 `&` 切、再按 `=` 切，最后百分号解码）。
///
/// 缺失返回 `None`；**不区分「参数不存在」与「参数为空」**（`?id=` 与无此参数
/// 都得到 `Some("")`）—— 调用方若要按空值走另一条分支，自己 `filter` 一下，
/// 这也正是 `accounts_usage` 取 `id` 时的写法。
///
/// 为什么提到 HTTP 层：`/api/update` 的 `current` 与本条各有一份私有实现，
/// 两者口径必须一致（都对应 JS 的 `URLSearchParams`），各写一份迟早会漂。
/// 既有的那份私有实现保持原样未动（避免顺手改动已交付路径），新代码请用这个。
pub fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = match pair.split_once('=') {
            Some((name, value)) => (name, value),
            None => (pair, ""),
        };
        if name == key {
            return Some(percent_decode(value));
        }
    }
    None
}

/// 百分号解码（对应 URLSearchParams 的解码；`+` 也算空格，与表单语义一致）。
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[index + 1..index + 3])
                    .ok()
                    .and_then(|text| u8::from_str_radix(text, 16).ok())
                {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 把查询串里的时间戳解析成毫秒整数（供 `/api/logs` 与 `/api/stats/*` 共用）。
///
/// **为什么不放在某个 api 模块里**：两个路由模块都要按同一口径解析 `start` / `end`，
/// 各写一份的话两份实现迟早会漂（今天一个容忍小数、明天一个不容忍），
/// 而这两个参数在两端表达的是同一件事。与 `parse_body` 一样归到 HTTP 层公共设施。
///
/// 解析规则（**非法一律返回 None，由调用方忽略该边界，不报错**）：
///   - 空串 / 全空白 → None（前端把筛选框清空时会发 `?start=`，这是合法形态）
///   - 整数优先按 `i64` 直解，避免大数值经浮点往返丢精度
///   - 其余尝试 `f64`（容忍 JS 侧 `Date.now()/1000` 之类带小数的形态），
///     但**只接受整值**：时间戳带小数没有意义，截断会悄悄挪动区间边界
///   - 非有限值（NaN / inf）与超出 i64 范围的取值 → None
///
/// 为什么不报错：`start` / `end` 是筛选条件，为一次填错让整页（日志页 / 报表页）
/// 报错，不如把该维度当作没筛 —— 页面照常出数据，只是范围宽一点。
pub fn parse_query_ms(value: Option<&String>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(number) = text.parse::<i64>() {
        return Some(number);
    }
    let number = text.parse::<f64>().ok().filter(|item| item.is_finite())?;
    if number.fract() != 0.0 || number.abs() > i64::MAX as f64 {
        return None;
    }
    Some(number as i64)
}

#[cfg(test)]
mod cors_tests {
    //! 网关面（`/v1/*`）CORS 的行为用例。
    //!
    //! ── 为什么要钉住这组行为（回归背景）────────────────────────
    //! `cors` 挂在 `panel_router` 里，而 axum 的 `Router::layer` **只作用于调用它
    //! 时已经存在的路由**：`router()` 是 `panel_router().merge(gateway_router())`，
    //! 合并进来的 `/v1/*` 拿不到面板那一层。表现出来就是：浏览器（任何第三方来源）
    //! 的预检 OPTIONS 落到 API Key 中间件上被 401 拒掉（预检按规范不携带
    //! `Authorization`），页面侧只看到一句「无法连接 API」。这里把网关面的行为
    //! 钉住：默认不动（与修复前一致），开关打开后按面板口径应答。
    //!
    //! 用 `oneshot` 直接打 Router，不起 serve、不占端口。

    use super::*;
    use axum::body::Body;
    use axum::routing::post;
    use tower::ServiceExt;

    #[tokio::test]
    async fn inference_limit_checks_streamed_bytes() {
        use axum::body::Bytes;
        for invalid in ["0", "bad", "18446744073709551616"] {
            assert!(parse_inference_limit(invalid.as_ref()).is_err());
        }
        let routes = Router::new().route("/", post(|_: Bytes| async { StatusCode::OK }));
        let router = inference_body_limit(routes.clone(), Some(3));
        for (tail, expected) in [("c", StatusCode::OK), ("cd", StatusCode::PAYLOAD_TOO_LARGE)] {
            let chunks = futures::stream::iter(["ab", tail].map(Ok::<_, std::io::Error>));
            let request = Request::post("/").body(Body::from_stream(chunks)).unwrap();
            assert_eq!(router.clone().oneshot(request).await.unwrap().status(), expected);
        }
        let declared = Request::post("/")
            .header(header::CONTENT_LENGTH, "4")
            .body(Body::empty())
            .unwrap();
        assert_eq!(router.oneshot(declared).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);

        let large = Request::post("/").body(Body::from(vec![0; 2 * 1024 * 1024 + 1])).unwrap();
        let unlimited = inference_body_limit(routes, None);
        assert_eq!(unlimited.oneshot(large).await.unwrap().status(), StatusCode::OK);
    }

    /// 与 `gateway_router` 网关面同构的最小路由：业务处理恒返回 200，
    /// 只用来观察 `cors_gateway` 在预检与普通请求上的行为。
    fn probe_router() -> Router {
        Router::new()
            .route("/v1/chat/completions", post(|| async { "ok" }))
            .layer(middleware::from_fn(cors_gateway))
    }

    async fn call(router: &Router, method: Method, path: &str) -> Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .expect("请求构造不应失败"),
            )
            .await
            .expect("Router 的错误类型是 Infallible")
    }

    /// 开关关闭（默认）→ 不应答预检、不带 CORS 头；打开 → 预检 204 + 三个头、
    /// 普通响应也带头。
    ///
    /// 两种状态写在同一个用例里：开关是进程级全局状态，拆成两个 `#[tokio::test]`
    /// 会被并行执行互相干扰（一个置 true、另一个正在断言 false）。
    #[test]
    fn gateway_cors_follows_switch() {
        crate::test_support::isolated(concat!(module_path!(), "::gateway_cors_follows_switch"), || {
            crate::test_support::runtime().block_on(gateway_cors_cases());
        });
    }

    async fn gateway_cors_cases() {
        crate::server::config::init(None);
        // ── 关闭（默认）：行为与修复前逐字一致 ──
        crate::server::config::set_cors_enabled(false);
        let router = probe_router();

        let preflight = call(&router, Method::OPTIONS, "/v1/chat/completions").await;
        assert_ne!(
            preflight.status(),
            StatusCode::NO_CONTENT,
            "关闭时中间件不应短路预检，它该继续往下走到鉴权"
        );
        assert!(
            !preflight
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "关闭时不应带 CORS 头"
        );

        // ── 打开：按面板路由的老口径应答 ──
        crate::server::config::set_cors_enabled(true);
        let router = probe_router();

        let preflight = call(&router, Method::OPTIONS, "/v1/chat/completions").await;
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*")
        );
        assert!(preflight
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_METHODS));
        assert!(preflight
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_HEADERS));

        let ok = call(&router, Method::POST, "/v1/chat/completions").await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert!(
            ok.headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "开关打开后普通响应也要带 CORS 头"
        );

        // 全局状态复位，避免影响同进程的其它用例
        crate::server::config::set_cors_enabled(false);
    }

    /// `attach_cors` 写满三个头（纯函数，不依赖运行时与配置快照）。
    #[test]
    fn attach_cors_writes_three_headers() {
        let mut headers = axum::http::HeaderMap::new();
        attach_cors(&mut headers);
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(),
            "*"
        );
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_METHODS).unwrap(),
            CORS_METHODS
        );
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_HEADERS).unwrap(),
            CORS_HEADERS
        );
    }
}

#[cfg(test)]
mod body_limit_tests {
    //! 网关面按端点的请求体上限与容量准入的回归用例。
    //!
    //! ── 为什么要钉住这组行为（回归背景）────────────────────────
    //! 网关面整体 `DefaultBodyLimit::disable()`（对话入口的大请求体是刻意的），
    //! 而 `count_tokens` 与工具端点此前既没有自己的上限、也不在容量准入的路径
    //! 表里：一把有效 Key 就能把任意大的请求体整包读进内存。这里用真实的
    //! `gateway_router` 把行为钉住：这几条路由各有明确上限（超限 413、临界值
    //! 照常处理），并且读请求体期间占着一张并发票 —— `/mcp/vision` 除外，见
    //! `capacity_admission::admit` 路径表里的说明。
    //!
    //! 配置快照（网关 Key）是进程级状态，每个用例都跑在 `test_support::isolated`
    //! 起的独立进程里。用例最远只走到 handler 的入参校验，不碰账号与上游。

    use super::*;
    use axum::body::{Body, Bytes};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Notify;
    use tower::ServiceExt;

    use crate::server::{
        config,
        core::{
            account_store::AccountStore,
            auth::AuthService,
            auto_checkin::AutoCheckin,
            billing::BillingService,
            login::LoginService,
            runtime_capacity,
            update::UpdateManager,
            upstream::UpstreamService,
        },
        db::Db,
        request_stats::{RequestStats, Retention},
    };

    const KEY: &str = "sk-body-limit-test";

    fn test_state() -> (ServerState, tempfile::TempDir) {
        let directory = tempfile::tempdir().expect("创建临时目录失败");
        let db = Db::open(&directory.path().join("agent2api.db")).expect("打开库失败");
        config::init(Some(db.clone()));
        assert!(
            config::replace_api_keys(json!([{
                "id": "body-limit",
                "name": "body-limit",
                "key": KEY,
                "enabled": true,
                "allowedProviders": [],
                "allowedModels": [],
            }])),
            "注册测试 Key 失败"
        );
        let store = AccountStore::with_db(Some(db.clone()));
        let auth = AuthService::new(store.clone());
        let billing = BillingService::new(auth.clone());
        let state = ServerState {
            port: 0,
            panel_port: None,
            host: "127.0.0.1".parse().unwrap(),
            local_panel: false,
            config_dir: directory.path().to_path_buf(),
            ui_dir: None,
            ui_assets: None,
            login: LoginService::new(store.clone()),
            upstream: UpstreamService::new(store.clone(), auth.clone()),
            auto_checkin: AutoCheckin::new(store.clone(), billing.clone()),
            update: UpdateManager::new(directory.path().join("updates")),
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
        (state, directory)
    }

    /// 一份最小的 `ServerState` 与网关路由（照 `keys_api` / `native_gateway_tests`
    /// 的写法搭），并注册一把不受限的网关 Key。
    fn gateway() -> (Router, tempfile::TempDir) {
        let (state, directory) = test_state();
        (gateway_router(state), directory)
    }

    async fn post(router: &Router, path: &str, body: impl Into<Body>) -> Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(path)
                    .header("x-api-key", KEY)
                    .body(body.into())
                    .expect("请求构造不应失败"),
            )
            .await
            .expect("Router 的错误类型是 Infallible")
    }

    async fn json_body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("读取响应体失败");
        serde_json::from_slice(&bytes).expect("响应体应是 JSON")
    }

    /// 一份正好 `len` 字节的合法 count_tokens 请求：一条用户消息，内容用 `a` 填充
    fn count_tokens_body(len: usize) -> Vec<u8> {
        const HEAD: &str = r#"{"model":"m","messages":[{"role":"user","content":""#;
        const TAIL: &str = r#""}]}"#;
        let mut body = String::with_capacity(len);
        body.push_str(HEAD);
        body.extend(std::iter::repeat('a').take(len - HEAD.len() - TAIL.len()));
        body.push_str(TAIL);
        assert_eq!(body.len(), len);
        body.into_bytes()
    }

    /// 工具端点、各自的请求体上限，以及「正好到上限但缺入参」的请求体会得到的
    /// handler 响应（与 `gateway_router` 的登记逐条对应）
    fn tool_routes() -> [(&'static str, usize, StatusCode); 6] {
        [
            (
                "/skill/web-search/search",
                api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                StatusCode::BAD_REQUEST,
            ),
            (
                "/skill/web-search/fetch",
                api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                StatusCode::BAD_REQUEST,
            ),
            (
                "/api/web-search/search",
                api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                StatusCode::BAD_REQUEST,
            ),
            (
                "/api/web-search/fetch",
                api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                StatusCode::BAD_REQUEST,
            ),
            (
                "/mcp/web-search",
                api::tool_runtime::MAX_SEARCH_REQUEST_BYTES,
                StatusCode::OK,
            ),
            (
                "/mcp/vision",
                api::tool_runtime::MAX_VISION_REQUEST_BYTES,
                StatusCode::OK,
            ),
        ]
    }

    /// 当前占着的网关并发票数（`Class::Request`）
    fn request_tickets() -> u64 {
        runtime_capacity::snapshot()["usage"]["requests"]
            .as_u64()
            .unwrap_or(0)
    }

    /// count_tokens 的请求体比上限多 1 字节：413，不再解析
    #[test]
    fn body_limits_count_tokens_rejects_oversized_request() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_count_tokens_rejects_oversized_request"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    let body = count_tokens_body(api::chat::MAX_COUNT_TOKENS_BYTES + 1);
                    let response = post(&router, "/v1/messages/count_tokens", body).await;
                    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
                });
            },
        );
    }

    /// count_tokens 的请求体正好等于上限：照常估算
    #[test]
    fn body_limits_count_tokens_allows_request_at_limit() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_count_tokens_allows_request_at_limit"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    let body = count_tokens_body(api::chat::MAX_COUNT_TOKENS_BYTES);
                    let response = post(&router, "/v1/messages/count_tokens", body).await;
                    assert_eq!(response.status(), StatusCode::OK);
                    let payload = json_body(response).await;
                    assert_eq!(payload["estimated"], json!(true));
                    assert!(payload["input_tokens"].as_u64().unwrap_or(0) > 0);
                });
            },
        );
    }

    /// 工具端点的请求体比上限多 1 字节：413，不进 handler
    #[test]
    fn body_limits_tool_endpoints_reject_oversized_requests() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_tool_endpoints_reject_oversized_requests"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    for (path, limit, _) in tool_routes() {
                        let response = post(&router, path, vec![b' '; limit + 1]).await;
                        assert_eq!(
                            response.status(),
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "{path} 超过 {limit} 字节应被拒"
                        );
                    }
                });
            },
        );
    }

    /// 工具端点的请求体正好等于上限：照常进到 handler，由各自的入参校验应答
    #[test]
    fn body_limits_tool_endpoints_allow_requests_at_limit() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_tool_endpoints_allow_requests_at_limit"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    for (path, limit, expected) in tool_routes() {
                        // `{}` 再用空白补到正好等于上限：合法 JSON，但缺入参，handler 不会打上游
                        let mut body = String::from("{}");
                        body.push_str(&" ".repeat(limit - 2));
                        assert_eq!(body.len(), limit);
                        let response = post(&router, path, body).await;
                        assert_eq!(
                            response.status(),
                            expected,
                            "{path} 正好 {limit} 字节应照常处理"
                        );
                    }
                });
            },
        );
    }

    /// 工具端点收到无效 Key：在读请求体之前就回 401。
    ///
    /// 请求体扣住永远不发完 —— handler 若先把 body 读进来才校验 Key，这个请求就完不成。
    /// `/api/web-search/*` 不挂 `require_api_key`，这条对它们尤其要紧：读 body 期间
    /// 正占着容量准入的并发票。
    #[test]
    fn body_limits_tool_endpoints_reject_invalid_key_before_reading_body() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_tool_endpoints_reject_invalid_key_before_reading_body"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    for path in [
                        "/api/web-search/search",
                        "/api/web-search/fetch",
                        "/skill/web-search/search",
                        "/mcp/web-search",
                    ] {
                        let body = Body::from_stream(futures::stream::once(
                            std::future::pending::<Result<Bytes, std::io::Error>>(),
                        ));
                        let request = Request::builder()
                            .method(Method::POST)
                            .uri(path)
                            .header("x-api-key", "not-a-valid-key")
                            .body(body)
                            .expect("请求构造不应失败");
                        let response =
                            tokio::time::timeout(Duration::from_secs(10), router.clone().oneshot(request))
                                .await
                                .unwrap_or_else(|_| panic!("{path} 无效 Key 不应等到读完请求体才拒绝"))
                                .expect("Router 的错误类型是 Infallible");
                        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
                    }
                });
            },
        );
    }

    /// 探针：向 `path` 发一个扣住不发的请求体，等 handler 开始读它（鉴权与准入都已
    /// 走完）时读一次容量快照；随后放行并读完响应。返回（读之前，读取期间，响应
    /// 结束之后）三时刻的并发票数。
    async fn request_tickets_around_body_read(router: &Router, path: &str) -> (u64, u64, u64) {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let signal = started.clone();
        let gate = release.clone();
        let body = Body::from_stream(futures::stream::once(async move {
            signal.notify_one();
            gate.notified().await;
            Ok::<_, std::io::Error>(Bytes::from_static(b"{}"))
        }));
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("x-api-key", KEY)
            .body(body)
            .expect("请求构造不应失败");
        let before = request_tickets();
        let task = tokio::spawn(router.clone().oneshot(request));
        tokio::time::timeout(Duration::from_secs(30), started.notified())
            .await
            .unwrap_or_else(|_| panic!("{path} 迟迟没有开始读请求体"));
        let during = request_tickets();
        release.notify_one();
        let response = task
            .await
            .expect("请求任务不应 panic")
            .expect("Router 的错误类型是 Infallible");
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("读取响应体失败");
        (before, during, request_tickets())
    }

    /// 读请求体期间占并发票的路径：`tool_routes` 里除 `/mcp/vision` 之外的全部
    /// （它为什么不占，见 `body_limits_vision_endpoint_is_not_admitted_twice`）。
    fn admitted_paths() -> Vec<&'static str> {
        let mut paths = vec!["/v1/chat/completions", "/v1/messages/count_tokens"];
        paths.extend(
            tool_routes()
                .iter()
                .filter(|(path, _, _)| *path != "/mcp/vision")
                .map(|(path, _, _)| *path),
        );
        paths
    }

    /// 容量准入：读请求体期间占着一张并发票，响应结束后释放。
    ///
    /// `/v1/chat/completions` 排在第一个：它是既有行为，用来确认探针本身没问题。
    #[test]
    fn body_limits_bounded_endpoints_hold_request_ticket() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_bounded_endpoints_hold_request_ticket"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    for path in admitted_paths() {
                        let (before, during, after) = request_tickets_around_body_read(&router, path).await;
                        assert_eq!(during, before + 1, "{path} 读请求体期间应占一张并发票");
                        assert_eq!(after, before, "{path} 响应结束后应释放并发票");
                    }
                });
            },
        );
    }

    /// `/mcp/vision` 不进容量准入的路径表：它在进程内调用
    /// `/v1/chat/completions` 做视觉分析，那一跳已经过容量准入（占并发票、按请求体
    /// 记内存预算）。外层再占一张，一次视觉分析就要两张并发票 —— `对话并发` 设为 1
    /// 时它会等到排队超时。外层只挂请求体上限（见 `tool_routes`）。
    #[test]
    fn body_limits_vision_endpoint_is_not_admitted_twice() {
        crate::test_support::isolated(
            concat!(module_path!(), "::body_limits_vision_endpoint_is_not_admitted_twice"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();
                    let (before, during, after) =
                        request_tickets_around_body_read(&router, "/mcp/vision").await;
                    assert_eq!(
                        during, before,
                        "/mcp/vision 读请求体期间不该再占并发票：内部的模型调用已经占过"
                    );
                    assert_eq!(after, before, "没有占过就不该有残留");
                });
            },
        );
    }

    #[test]
    fn gemini_v1beta_routes_auth_count_tokens_and_error_envelope() {
        crate::test_support::isolated(
            concat!(module_path!(), "::gemini_v1beta_routes_auth_count_tokens_and_error_envelope"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (router, _directory) = gateway();

                    // 1. GET /v1beta/models 无 Key 返回 { models: [...] }
                    let req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1beta/models")
                        .body(Body::empty())
                        .unwrap();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::OK);
                    let body = json_body(resp).await;
                    assert!(body["models"].is_array());

                    // 1b. GET /v1beta/models/{*spec} 无 Key 放行（不存在时返回 Gemini 404），带无效 Key 返回 401
                    let req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1beta/models/nonexistent-gemini-model")
                        .body(Body::empty())
                        .unwrap();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
                    let body = json_body(resp).await;
                    assert_eq!(body["error"]["code"], 404);
                    assert_eq!(body["error"]["status"], "NOT_FOUND");

                    let req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1beta/models/gemini-2.5-pro?key=bad-key")
                        .body(Body::empty())
                        .unwrap();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
                    let body = json_body(resp).await;
                    assert_eq!(body["error"]["code"], 401);
                    assert_eq!(body["error"]["status"], "UNAUTHENTICATED");

                    // 2. POST /v1beta/models/... 无效 Key 返回 Gemini 错误信封（401 UNAUTHENTICATED）
                    let req = Request::builder()
                        .method(Method::POST)
                        .uri("/v1beta/models/gemini-2.5-pro:countTokens?key=bad-key")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#))
                        .unwrap();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
                    let body = json_body(resp).await;
                    assert_eq!(body["error"]["code"], 401);
                    assert_eq!(body["error"]["status"], "UNAUTHENTICATED");

                    // 3. POST :countTokens 支持 x-goog-api-key 与 ?key= 鉴权，并返回 { totalTokens }
                    for (uri, use_header) in [
                        ("/v1beta/models/gemini-2.5-pro:countTokens", true),
                        (&format!("/v1beta/models/google/gemini-2.5-pro:countTokens?key={KEY}"), false),
                    ] {
                        let mut builder = Request::builder()
                            .method(Method::POST)
                            .uri(uri)
                            .header("content-type", "application/json");
                        if use_header {
                            builder = builder.header("x-goog-api-key", KEY);
                        }
                        let req = builder
                            .body(Body::from(r#"{"contents":[{"role":"user","parts":[{"text":"hello world"}]}]}"#))
                            .unwrap();
                        let resp = router.clone().oneshot(req).await.unwrap();
                        assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
                        let body = json_body(resp).await;
                        assert!(body["totalTokens"].as_i64().unwrap_or(0) > 0);
                    }

                    // 4. 未知动作返回 Gemini 404 NOT_FOUND 错误信封
                    let req = Request::builder()
                        .method(Method::POST)
                        .uri("/v1beta/models/gemini-2.5-pro:unknownAction")
                        .header("x-goog-api-key", KEY)
                        .body(Body::from("{}"))
                        .unwrap();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
                    let body = json_body(resp).await;
                    assert_eq!(body["error"]["code"], 404);
                    assert_eq!(body["error"]["status"], "NOT_FOUND");
                });
            },
        );
    }

    #[test]
    fn require_api_key_extracts_client_ip_only_for_trusted_proxies() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::require_api_key_extracts_client_ip_only_for_trusted_proxies"
            ),
            || {
                crate::test_support::runtime().block_on(async {
                    use axum::extract::ConnectInfo;
                    use std::net::SocketAddr;

                    std::env::set_var(
                        crate::server::trusted_proxies::ENV_TRUSTED_PROXIES,
                        "127.0.0.1/32,10.0.0.0/8",
                    );
                    crate::server::config::init(None);
                    let app = Router::new()
                        .route(
                            "/api/probe-ip",
                            get(|ip: Option<axum::extract::Extension<crate::server::request_stats::RequestClientIp>>| async move {
                                ip.map(|axum::extract::Extension(val)| val.0).unwrap_or_default()
                            }),
                        )
                        .layer(middleware::from_fn(require_api_key));

                    // 可信反代（127.0.0.1）+ X-Forwarded-For -> 剥离可信链取真实客户端 IP
                    let mut req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/probe-ip")
                        .header("x-forwarded-for", "1.2.3.4, 203.0.113.5, 10.0.0.2")
                        .body(Body::empty())
                        .unwrap();
                    req.extensions_mut()
                        .insert(ConnectInfo("127.0.0.1:54321".parse::<SocketAddr>().unwrap()));
                    let resp = app.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::OK);
                    let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
                    assert_eq!(std::str::from_utf8(&body).unwrap(), "203.0.113.5");

                    // 不可信对端（203.0.113.99）带 X-Forwarded-For -> 忽略请求头，保留直连 IP
                    let mut untrusted = Request::builder()
                        .method(Method::GET)
                        .uri("/api/probe-ip")
                        .header("x-forwarded-for", "8.8.8.8")
                        .body(Body::empty())
                        .unwrap();
                    untrusted
                        .extensions_mut()
                        .insert(ConnectInfo("203.0.113.99:54321".parse::<SocketAddr>().unwrap()));
                    let resp = app.oneshot(untrusted).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::OK);
                    let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
                    assert_eq!(std::str::from_utf8(&body).unwrap(), "203.0.113.99");
                });
            },
        );
    }

    #[test]
    fn split_port_panel_and_combined_routers_serve_health() {
        crate::test_support::isolated(
            concat!(module_path!(), "::split_port_panel_and_combined_routers_serve_health"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (mut state, directory) = test_state();
                    // 模拟 headless 分端口托管静态 UI 目录，确保 /health 命中路由而非静态兜底 404。
                    state.set_ui_dir(directory.path().to_path_buf());

                    let panel = panel_router(state.clone());
                    let gateway = gateway_router(state.clone());
                    let combined = router(state);

                    for (label, target) in [("panel", &panel), ("gateway", &gateway), ("combined", &combined)] {
                        let resp = target
                            .clone()
                            .oneshot(
                                Request::builder()
                                    .method(Method::GET)
                                    .uri("/health")
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        assert_eq!(resp.status(), StatusCode::OK, "{label} router GET /health 应返回 200");
                        assert_eq!(
                            resp.headers()
                                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                                .and_then(|value| value.to_str().ok()),
                            Some("*"),
                            "{label} router /health 应带无条件 CORS 头"
                        );
                        let body = json_body(resp).await;
                        assert!(
                            body["status"].is_string(),
                            "{label} router /health 应返回带字符串 status 的 JSON: {body}"
                        );
                    }

                    // 面板端口 OPTIONS /health 应正常走 CORS 预检，POST /health 仍按 404 处理，且不暴露 /v1/models。
                    let preflight = panel
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::OPTIONS)
                                .uri("/health")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
                    assert_eq!(
                        preflight
                            .headers()
                            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                            .and_then(|value| value.to_str().ok()),
                        Some("*")
                    );

                    let bad_method = panel
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::POST)
                                .uri("/health")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(bad_method.status(), StatusCode::NOT_FOUND);

                    let gateway_only = panel
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/v1/models")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(gateway_only.status(), StatusCode::NOT_FOUND);
                });
            },
        );
    }

    #[test]
    fn management_auth_matrix_covers_auth_routes_panel_gate_and_api_key_policy() {
        crate::test_support::isolated(
            concat!(module_path!(), "::management_auth_matrix_covers_auth_routes_panel_gate_and_api_key_policy"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (state, _dir) = test_state();
                    let (db, _db_guard) = crate::server::db::test_temp::TempDb::open("mgmt-auth-matrix");
                    crate::server::config::init(Some(db.clone()));
                    crate::server::access::attach_db(Some(db));
                    let panel = panel_router(state);
                    let created = crate::server::core::api_keys::add(
                        "管理测试Key",
                        Some("sk-mgmt-matrix-test-9x2p"),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        crate::server::core::api_keys::KeyListModes::default(),
                        None,
                        None,
                        None,
                    )
                    .unwrap();

                    // 高危 2：未注册管理员 + panel_gate 开启时，/api/panel/account 等受保护路由不再例外放行
                    crate::server::access::set_panel_gate(true);
                    let gated = panel
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/account")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(gated.status(), StatusCode::UNAUTHORIZED);

                    // 高危 1：未带凭证访问 /auth/login 与 /auth/logout 必须走管理鉴权（401）
                    for auth_path in ["/auth/login", "/auth/logout"] {
                        let resp = panel
                            .clone()
                            .oneshot(
                                Request::builder()
                                    .method(Method::POST)
                                    .uri(auth_path)
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{auth_path} 应拒绝未授权请求");
                    }

                    // 注册管理员 -> 进入 panel_auth == true
                    let hash = bcrypt::hash("StrongPass!2026", 4).unwrap();
                    crate::server::access::setup_admin("admin", &hash).unwrap();
                    crate::server::config::set_allow_api_key_management(false);

                    // 中危 3：默认不允许 API Key 访问管理接口（含 SSE panel_events）
                    let key_denied = panel
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/config")
                                .header("x-api-key", &created.key)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(key_denied.status(), StatusCode::FORBIDDEN);
                    let body = json_body(key_denied).await;
                    assert_eq!(body["error"]["code"], "api_key_management_disabled");

                    let mut key_headers = axum::http::HeaderMap::new();
                    key_headers.insert("x-api-key", HeaderValue::from_str(&created.key).unwrap());
                    assert!(!crate::server::api::panel_events::authorized_for_test(&key_headers));

                    // 开启允许 Key 管理后，普通管理接口放行，高危路径仍要求管理员会话
                    crate::server::config::set_allow_api_key_management(true);
                    let key_ok = panel
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/config")
                                .header("x-api-key", &created.key)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(key_ok.status(), StatusCode::OK);
                    assert!(crate::server::api::panel_events::authorized_for_test(&key_headers));

                    for high_risk in [
                        (Method::GET, "/api/panel/api-key-management"),
                        (Method::GET, "/api/panel/ip-whitelist"),
                        (Method::GET, "/api/panel/ip-blacklist"),
                        (Method::POST, "/api/panel/change-password"),
                        (Method::GET, "/api/panel/oauth/settings"),
                    ] {
                        let resp = panel
                            .clone()
                            .oneshot(
                                Request::builder()
                                    .method(high_risk.0.clone())
                                    .uri(high_risk.1)
                                    .header("x-api-key", &created.key)
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{} 应硬性要求管理员会话", high_risk.1);
                        let body = json_body(resp).await;
                        assert_eq!(body["error"]["code"], "admin_session_required");
                    }

                    // 管理员会话可以访问高危接口
                    let session = crate::server::access::IssuedSession::new_session();
                    let admin_ok = panel
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/ip-whitelist")
                                .header("x-panel-token", &session.access_token)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(admin_ok.status(), StatusCode::OK);
                });
            },
        );
    }

    #[test]
    fn ip_whitelist_middleware_enforces_panel_gateway_health_and_static_pages() {
        crate::test_support::isolated(
            concat!(module_path!(), "::ip_whitelist_middleware_enforces_panel_gateway_health_and_static_pages"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (mut state, directory) = test_state();
                    std::fs::write(directory.path().join("index.html"), "<html>ok</html>").unwrap();
                    state.set_ui_dir(directory.path().to_path_buf());
                    let panel = panel_router(state.clone());
                    let gateway = gateway_router(state);

                    crate::server::access::ip_whitelist::add_entry("198.51.100.0/24", Some("allow")).unwrap();
                    crate::server::access::ip_whitelist::update_settings(
                        &json!({ "enabled": true, "scope": "all", "exemptLoopback": true }),
                        Some("127.0.0.1".parse().unwrap()),
                        true,
                    )
                    .unwrap();

                    // 非白名单访问面板 API -> 403 JSON ip_not_whitelisted
                    use axum::extract::ConnectInfo;
                    use std::net::SocketAddr;
                    let mut req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/config")
                        .body(Body::empty())
                        .unwrap();
                    req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50000".parse::<SocketAddr>().unwrap()));
                    let resp = panel.clone().oneshot(req).await.unwrap();
                    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
                    let body = json_body(resp).await;
                    assert_eq!(body["code"], "ip_not_whitelisted");

                    // 非白名单访问 /auth/login -> 403 JSON
                    let mut auth_req = Request::builder()
                        .method(Method::POST)
                        .uri("/auth/login")
                        .body(Body::empty())
                        .unwrap();
                    auth_req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50001".parse::<SocketAddr>().unwrap()));
                    assert_eq!(panel.clone().oneshot(auth_req).await.unwrap().status(), StatusCode::FORBIDDEN);

                    // 非白名单访问面板静态页 -> 403 text/plain
                    let mut static_req = Request::builder()
                        .method(Method::GET)
                        .uri("/")
                        .body(Body::empty())
                        .unwrap();
                    static_req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50002".parse::<SocketAddr>().unwrap()));
                    let static_resp = panel.clone().oneshot(static_req).await.unwrap();
                    assert_eq!(static_resp.status(), StatusCode::FORBIDDEN);
                    assert!(static_resp
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.starts_with("text/plain")));

                    // 非白名单访问网关 /v1/models -> 403 GatewayError ip_not_whitelisted
                    let mut gw_req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models")
                        .body(Body::empty())
                        .unwrap();
                    gw_req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50003".parse::<SocketAddr>().unwrap()));
                    let gw_resp = gateway.clone().oneshot(gw_req).await.unwrap();
                    assert_eq!(gw_resp.status(), StatusCode::FORBIDDEN);
                    let gw_body = json_body(gw_resp).await;
                    assert_eq!(gw_body["error"]["code"], "ip_not_whitelisted");

                    // 非白名单访问网关 /v1beta/models -> 403 Gemini 错误信封
                    let mut gem_req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1beta/models")
                        .body(Body::empty())
                        .unwrap();
                    gem_req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50004".parse::<SocketAddr>().unwrap()));
                    let gem_resp = gateway.clone().oneshot(gem_req).await.unwrap();
                    assert_eq!(gem_resp.status(), StatusCode::FORBIDDEN);

                    // /health 永远放行
                    let mut health_req = Request::builder()
                        .method(Method::GET)
                        .uri("/health")
                        .body(Body::empty())
                        .unwrap();
                    health_req.extensions_mut()
                        .insert(ConnectInfo("203.0.113.5:50005".parse::<SocketAddr>().unwrap()));
                    assert_eq!(gateway.clone().oneshot(health_req).await.unwrap().status(), StatusCode::OK);

                    // 白名单 IP 放行（含网关 /v1/models）
                    let mut allowed_req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models")
                        .body(Body::empty())
                        .unwrap();
                    allowed_req.extensions_mut()
                        .insert(ConnectInfo("198.51.100.7:50006".parse::<SocketAddr>().unwrap()));
                    assert_eq!(gateway.clone().oneshot(allowed_req).await.unwrap().status(), StatusCode::OK);

                    // 可信反代（127.0.0.1）转发非白名单客户端 IP：因默认 trusted_proxies 未包含外网时忽略 XFF，
                    // 而本机回环豁免开启，所以直连 127.0.0.1 默认放行（防误锁）
                    let mut lo_req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models")
                        .header("x-forwarded-for", "203.0.113.5")
                        .body(Body::empty())
                        .unwrap();
                    lo_req.extensions_mut()
                        .insert(ConnectInfo("127.0.0.1:50007".parse::<SocketAddr>().unwrap()));
                    assert_eq!(gateway.oneshot(lo_req).await.unwrap().status(), StatusCode::OK);
                });
            },
        );
    }

    #[test]
    fn ip_blacklist_middleware_respects_gateway_isolation_and_authenticated_admin_exemption() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::ip_blacklist_middleware_respects_gateway_isolation_and_authenticated_admin_exemption"
            ),
            || {
                crate::test_support::runtime().block_on(async {
                    use axum::extract::ConnectInfo;
                    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

                    let (state, _dir) = test_state();
                    let (db, _db_guard) =
                        crate::server::db::test_temp::TempDb::open("ip-blacklist-middleware");
                    crate::server::config::init(Some(db.clone()));
                    crate::server::access::attach_db(Some(db));
                    let panel = panel_router(state.clone());
                    let gateway = gateway_router(state);

                    let hash = bcrypt::hash("StrongPass!2026", 4).unwrap();
                    crate::server::access::setup_admin("admin", &hash).unwrap();
                    let session = crate::server::access::IssuedSession::new_session();

                    crate::server::access::ip_blacklist::clear_all();
                    crate::server::access::ip_blacklist::update_settings(&json!({
                        "enabled": true,
                        "maxFailures": 1,
                        "banMinutes": 5,
                        "progressive": false,
                        "scope": "all",
                        "exemptLoopback": true,
                        "gatewayAuthEnabled": true,
                        "gatewayMaxFailures": 3,
                        "gatewayWindowSeconds": 120,
                        "gatewayBanMinutes": 15
                    }))
                    .unwrap();

                    // 规则 1：网关 401 爆破触发自动封禁 -> 仅拦截网关面，不连坐管理面板
                    let gw_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 61));
                    let gw_peer: SocketAddr = SocketAddr::new(gw_ip, 51001);
                    for _ in 0..3 {
                        crate::server::access::ip_blacklist::record_gateway_auth_failure(gw_ip);
                    }

                    let mut gw_blocked_req = Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models")
                        .body(Body::empty())
                        .unwrap();
                    gw_blocked_req.extensions_mut().insert(ConnectInfo(gw_peer));
                    let gw_blocked_resp = gateway.clone().oneshot(gw_blocked_req).await.unwrap();
                    assert_eq!(gw_blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);

                    let mut panel_allowed_req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/config")
                        .header("x-panel-token", &session.access_token)
                        .body(Body::empty())
                        .unwrap();
                    panel_allowed_req.extensions_mut().insert(ConnectInfo(gw_peer));
                    assert_eq!(
                        panel.clone().oneshot(panel_allowed_req).await.unwrap().status(),
                        StatusCode::OK
                    );

                    // 规则 2：面板登录自动封禁 -> 拦截未登录访客（含结构化 blocked 详情），但不反锁已登录管理员
                    let bridge_ip = IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1));
                    let bridge_peer: SocketAddr = SocketAddr::new(bridge_ip, 51002);
                    crate::server::access::ip_blacklist::record_login_failure(bridge_ip);

                    let mut anon_req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/session")
                        .body(Body::empty())
                        .unwrap();
                    anon_req.extensions_mut().insert(ConnectInfo(bridge_peer));
                    let anon_resp = panel.clone().oneshot(anon_req).await.unwrap();
                    assert_eq!(anon_resp.status(), StatusCode::TOO_MANY_REQUESTS);
                    let anon_body = json_body(anon_resp).await;
                    assert_eq!(anon_body["code"], "ip_blacklisted");
                    assert_eq!(anon_body["blocked"]["ip"], "172.17.0.1");
                    assert_eq!(anon_body["blocked"]["source"], "auto");
                    assert_eq!(anon_body["blocked"]["permanent"], false);
                    assert_eq!(anon_body["blocked"]["isPrivateIp"], true);

                    let mut authed_req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/config")
                        .header("x-panel-token", &session.access_token)
                        .body(Body::empty())
                        .unwrap();
                    authed_req.extensions_mut().insert(ConnectInfo(bridge_peer));
                    assert_eq!(
                        panel.clone().oneshot(authed_req).await.unwrap().status(),
                        StatusCode::OK
                    );

                    // 已登录管理员访问 /api/panel/refresh（仅持有效 refresh 令牌）也放行
                    let mut refresh_req = Request::builder()
                        .method(Method::POST)
                        .uri("/api/panel/refresh?auth-mode=body")
                        .header("x-panel-refresh", &session.refresh_token)
                        .body(Body::empty())
                        .unwrap();
                    refresh_req.extensions_mut().insert(ConnectInfo(bridge_peer));
                    assert_eq!(
                        panel.clone().oneshot(refresh_req).await.unwrap().status(),
                        StatusCode::OK
                    );

                    // 手动封禁：即便持有已登录管理员会话，也必须立即拦截并返回结构化 429
                    let manual_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 77));
                    let manual_peer: SocketAddr = SocketAddr::new(manual_ip, 51003);
                    crate::server::access::ip_blacklist::ban_ip(
                        "198.51.100.77",
                        None,
                        Some("手动拉黑测试"),
                        None,
                    )
                    .unwrap();

                    let session2 = crate::server::access::IssuedSession::new_session();
                    let mut manual_req = Request::builder()
                        .method(Method::GET)
                        .uri("/api/config")
                        .header("x-panel-token", &session2.access_token)
                        .body(Body::empty())
                        .unwrap();
                    manual_req.extensions_mut().insert(ConnectInfo(manual_peer));
                    let manual_resp = panel.oneshot(manual_req).await.unwrap();
                    assert_eq!(manual_resp.status(), StatusCode::TOO_MANY_REQUESTS);
                    let manual_body = json_body(manual_resp).await;
                    assert_eq!(manual_body["code"], "ip_blacklisted");
                    assert_eq!(manual_body["blocked"]["source"], "manual");
                    assert_eq!(manual_body["blocked"]["permanent"], true);
                    assert_eq!(manual_body["blocked"]["reason"], "手动拉黑测试");
                });
            },
        );
    }

    #[test]
    fn safe_entry_middleware_gates_panel_and_preserves_gateway_and_pass_flows() {
        crate::test_support::isolated(
            concat!(module_path!(), "::safe_entry_middleware_gates_panel_and_preserves_gateway_and_pass_flows"),
            || {
                crate::test_support::runtime().block_on(async {
                    let (mut state, directory) = test_state();
                    std::fs::write(directory.path().join("index.html"), "<html>panel</html>").unwrap();
                    std::fs::write(directory.path().join("login.html"), "<html>login</html>").unwrap();
                    std::fs::write(directory.path().join("m.html"), "<html>mobile</html>").unwrap();
                    state.set_ui_dir(directory.path().to_path_buf());
                    let combined = router(state.clone());

                    crate::server::access::safe_entry::reset_for_tests(None, false);
                    crate::server::access::safe_entry::update(&json!({
                        "enabled": true,
                        "path": "secret-gate-99"
                    }))
                    .unwrap();

                    // 1. 网关 API（/v1/models）与 /health 不受安全入口影响
                    let health_resp = combined
                        .clone()
                        .oneshot(Request::builder().method(Method::GET).uri("/health").body(Body::empty()).unwrap())
                        .await
                        .unwrap();
                    assert_eq!(health_resp.status(), StatusCode::OK);

                    let models_resp = combined
                        .clone()
                        .oneshot(Request::builder().method(Method::GET).uri("/v1/models").body(Body::empty()).unwrap())
                        .await
                        .unwrap();
                    assert_eq!(models_resp.status(), StatusCode::OK);

                    // 2. 无安全入口凭证直接访问管理页面与登录边界接口 -> 中性 404
                    for (method, uri) in [
                        (Method::GET, "/"),
                        (Method::GET, "/login"),
                        (Method::GET, "/m"),
                        (Method::GET, "/api/panel/status"),
                        (Method::POST, "/api/panel/login"),
                        (Method::GET, "/api/panel/captcha"),
                        (Method::GET, "/api/panel/turnstile"),
                        (Method::GET, "/api/panel/oauth/start?provider=github"),
                    ] {
                        let resp = combined
                            .clone()
                            .oneshot(Request::builder().method(method).uri(uri).body(Body::empty()).unwrap())
                            .await
                            .unwrap();
                        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri} 应返回 404");
                        let text = String::from_utf8(
                            axum::body::to_bytes(resp.into_body(), 4096).await.unwrap().to_vec(),
                        )
                        .unwrap();
                        assert_eq!(text, "404 Not Found");
                    }

                    // 3. 访问正确安全入口 -> 302 到 /login 并下发 HttpOnly 通行 Cookie
                    let entry_resp = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(entry_resp.status(), StatusCode::FOUND);
                    assert_eq!(
                        entry_resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
                        Some("/login")
                    );
                    let set_cookie = entry_resp
                        .headers()
                        .get(header::SET_COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .expect("应下发安全入口通行 Cookie")
                        .to_string();
                    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

                    // 访问 /<entry>/m -> 302 到 /login?next=%2Fm
                    let mobile_entry_resp = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/secret-gate-99/m")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(mobile_entry_resp.status(), StatusCode::FOUND);
                    assert_eq!(
                        mobile_entry_resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
                        Some("/login?next=%2Fm")
                    );

                    // 4. 携带通行 Cookie 可正常访问登录页与 /api/panel/status
                    let login_ok = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/login")
                                .header("cookie", &cookie_pair)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(login_ok.status(), StatusCode::OK);

                    let status_ok = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/status")
                                .header("cookie", &cookie_pair)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(status_ok.status(), StatusCode::OK);

                    // 5. 携带 x-panel-entry 请求头（桌面远端/手机端）可访问 /api/panel/status
                    let header_ok = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/status")
                                .header("x-panel-entry", "secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(header_ok.status(), StatusCode::OK);

                    // 6. Turnstile / 插件验证承载页 iframe 携带 ?entry= 放行（普通接口不接受 ?entry=）
                    let turnstile_ok = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/turnstile?entry=secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_ne!(turnstile_ok.status(), StatusCode::NOT_FOUND);

                    let plugin_frame_denied = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/plugin-captcha/frame/tcaptcha")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(plugin_frame_denied.status(), StatusCode::NOT_FOUND);

                    let plugin_frame_ok = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/plugin-captcha/frame/tcaptcha?entry=secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(plugin_frame_ok.status(), StatusCode::OK);
                    assert_eq!(
                        plugin_frame_ok.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
                        Some("no-store")
                    );
                    assert_eq!(
                        plugin_frame_ok.headers().get(header::REFERRER_POLICY).and_then(|v| v.to_str().ok()),
                        Some("no-referrer")
                    );
                    assert!(
                        plugin_frame_ok
                            .headers()
                            .get(header::CONTENT_SECURITY_POLICY)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|csp| !csp.contains("'self'"))
                    );

                    let plugin_frame_unknown = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/plugin-captcha/frame/unknown?entry=secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(plugin_frame_unknown.status(), StatusCode::NOT_FOUND);

                    let status_query_denied = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/status?entry=secret-gate-99")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(status_query_denied.status(), StatusCode::NOT_FOUND);

                    // 7. OAuth 回调路径放行（自身受一次性 state 保护）
                    let oauth_cb = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/oauth/callback")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_ne!(oauth_cb.status(), StatusCode::NOT_FOUND);

                    // 8. 更换安全入口后，旧 Cookie 立刻失效
                    crate::server::access::safe_entry::update(&json!({
                        "enabled": true,
                        "path": "rotated-gate-88"
                    }))
                    .unwrap();
                    let stale_cookie_resp = combined
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/api/panel/status")
                                .header("cookie", &cookie_pair)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(stale_cookie_resp.status(), StatusCode::NOT_FOUND);

                    // 清理全局静态状态
                    crate::server::access::safe_entry::reset_for_tests(None, false);
                });
            },
        );
    }

    #[test]
    fn panel_boot_redirect_defers_viewport_routing_to_client() {
        let iphone_ua = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 Version/17.4 Mobile/15E148 Safari/604.1";

        // 已放行（from=login）时，服务端不再按 UA 强制把 / 重定向到 /m，交由浏览器按屏幕尺寸自适应
        let req = Request::builder()
            .method(Method::GET)
            .uri("/?from=login")
            .header(header::USER_AGENT, iphone_ua)
            .body(Body::empty())
            .unwrap();
        assert!(panel_boot_redirect(&req).is_none());
    }

    #[test]
    fn audio_transcriptions_route_works_and_rejects_private_or_duplicate_prefixes() {
        crate::test_support::isolated(
            concat!(
                module_path!(),
                "::audio_transcriptions_route_works_and_rejects_private_or_duplicate_prefixes"
            ),
            || {
                crate::test_support::runtime().block_on(async {
                    use std::sync::{Arc, Mutex};
                    use tokio::net::TcpListener;

                    // 启动一个本机模拟 OpenAI Whisper 上游
                    let captured: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
                    let captured_clone = captured.clone();
                    let upstream_app = Router::new().route(
                        "/v1/audio/transcriptions",
                        axum::routing::post(move |mut multipart: axum::extract::Multipart| {
                            let captured = captured_clone.clone();
                            async move {
                                let mut fields = Vec::new();
                                let mut response_format = String::new();
                                let mut file_len = 0usize;
                                while let Ok(Some(field)) = multipart.next_field().await {
                                    let name = field.name().unwrap_or("").to_string();
                                    if name == "file" {
                                        let bytes = field.bytes().await.unwrap_or_default();
                                        file_len = bytes.len();
                                    } else {
                                        let text = field.text().await.unwrap_or_default();
                                        if name == "response_format" {
                                            response_format = text.clone();
                                        }
                                        fields.push((name, text));
                                    }
                                }
                                fields.push(("__file_len".to_string(), file_len.to_string()));
                                *captured.lock().unwrap() = fields;
                                if response_format == "text" {
                                    Response::builder()
                                        .status(200)
                                        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                                        .body(Body::from("你好，Agent2API"))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(200)
                                        .header(header::CONTENT_TYPE, "application/json")
                                        .body(Body::from(r#"{"text":"你好，Agent2API"}"#))
                                        .unwrap()
                                }
                            }
                        }),
                    );
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let addr = listener.local_addr().unwrap();
                    let server_task = tokio::spawn(async move {
                        let _ = axum::serve(listener, upstream_app).await;
                    });

                    let (state, _dir) = test_state();
                    let provider = crate::server::core::custom_providers::create(&json!({
                        "name": "Local Whisper",
                        "protocol": crate::server::core::custom_providers::PROTOCOL_TRANSCRIPTION,
                        "baseUrl": format!("http://{addr}/v1"),
                    }))
                    .unwrap();
                    let provider_id = provider["id"].as_str().unwrap().to_string();
                    state
                        .store()
                        .add_custom_account(&provider_id, &json!({ "noAuth": true }), Some("local"))
                        .unwrap();
                    crate::server::core::custom_providers::set_models(
                        &provider_id,
                        json!([{ "id": "whisper-1", "enabled": true, "reasoning": "" }]),
                        json!([{ "alias": "asr-alias", "target": "whisper-1", "enabled": true, "reasoning": "" }]),
                    )
                    .unwrap();

                    let gw = gateway_router(state);

                    // 1. 明确拒绝私有路径 /v1/tools/asr 与重复前缀 /v1/v1/*（404）
                    for rejected in [
                        "/v1/tools/asr",
                        "/v1/v1/tools/asr",
                        "/v1/v1/audio/transcriptions",
                    ] {
                        let resp = post(&gw, rejected, Body::empty()).await;
                        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "路径 {rejected} 应返回 404");
                    }

                    // 2. /v1/models 为转写模型标注 kind: "transcription"
                    let models_resp = gw
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::GET)
                                .uri("/v1/models")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(models_resp.status(), StatusCode::OK);
                    let models_json = json_body(models_resp).await;
                    let list = models_json["data"].as_array().unwrap();
                    let whisper = list.iter().find(|m| m["id"] == "whisper-1").expect("whisper-1 应在模型列表中");
                    assert_eq!(whisper["kind"], json!("transcription"));

                    // 3. 对话端点拒绝转写模型并提示使用 /v1/audio/transcriptions
                    let chat_resp = gw
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::POST)
                                .uri("/v1/chat/completions")
                                .header("x-api-key", KEY)
                                .header(header::CONTENT_TYPE, "application/json")
                                .body(Body::from(r#"{"model":"whisper-1","messages":[{"role":"user","content":"hi"}]}"#))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(chat_resp.status(), StatusCode::BAD_REQUEST);
                    let chat_err = json_body(chat_resp).await;
                    assert_eq!(chat_err["error"]["code"], json!("transcription_endpoint_required"));

                    // 4. 标准 POST /v1/audio/transcriptions：校验别名映射、重复表单键与 JSON 透传
                    let boundary = "----wb-e2e-asr";
                    let wav = api::transcriptions::synthetic_test_wav();
                    let build_multipart = |extra_format: Option<&str>| {
                        let mut raw = Vec::new();
                        raw.extend_from_slice(
                            format!(
                                "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nasr-alias\r\n\
                                 --{boundary}\r\nContent-Disposition: form-data; name=\"languages[]\"\r\n\r\nzh\r\n\
                                 --{boundary}\r\nContent-Disposition: form-data; name=\"languages[]\"\r\n\r\nen\r\n"
                            )
                            .as_bytes(),
                        );
                        if let Some(fmt) = extra_format {
                            raw.extend_from_slice(
                                format!(
                                    "--{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\n{fmt}\r\n"
                                )
                                .as_bytes(),
                            );
                        }
                        raw.extend_from_slice(
                            format!(
                                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"录音.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
                            )
                            .as_bytes(),
                        );
                        raw.extend_from_slice(&wav);
                        raw.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
                        raw
                    };

                    let asr_resp = gw
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::POST)
                                .uri("/v1/audio/transcriptions")
                                .header("x-api-key", KEY)
                                .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
                                .body(Body::from(build_multipart(None)))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(asr_resp.status(), StatusCode::OK);
                    let asr_json = json_body(asr_resp).await;
                    assert_eq!(asr_json["text"], json!("你好，Agent2API"));
                    let sent = captured.lock().unwrap().clone();
                    assert!(sent.contains(&("model".to_string(), "whisper-1".to_string())));
                    assert!(sent.contains(&("languages[]".to_string(), "zh".to_string())));
                    assert!(sent.contains(&("languages[]".to_string(), "en".to_string())));
                    assert!(sent.contains(&("__file_len".to_string(), wav.len().to_string())));

                    // 5. 纯文本 response_format=text 完整透传 Content-Type 与正文
                    let text_resp = gw
                        .oneshot(
                            Request::builder()
                                .method(Method::POST)
                                .uri("/v1/audio/transcriptions")
                                .header("x-api-key", KEY)
                                .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
                                .body(Body::from(build_multipart(Some("text"))))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(text_resp.status(), StatusCode::OK);
                    assert!(text_resp
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.starts_with("text/plain")));
                    let text_bytes = axum::body::to_bytes(text_resp.into_body(), 1024 * 1024)
                        .await
                        .unwrap();
                    assert_eq!(std::str::from_utf8(&text_bytes).unwrap(), "你好，Agent2API");

                    server_task.abort();
                });
            },
        );
    }
}
