//! 登录窗口域名白名单、回调识别、提供商归一化与社交入口恢复脚本。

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
pub(super) fn social_restore_script() -> String {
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
pub(super) fn allowed_hosts(provider: &str) -> Option<&'static [&'static str]> {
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
pub(super) fn host_allowed(url: &url::Url, provider: &str, social_restore: bool) -> bool {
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
pub(super) fn is_login_callback(url: &url::Url, provider: &str) -> bool {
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
pub(super) fn normalize_provider(provider: &str) -> Result<&'static str, String> {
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
