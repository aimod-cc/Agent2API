//! 登录窗口显式域名策略与 WorkBuddy 国际版社交入口恢复辅助。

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
/// 在 iframe 的文档里生效，就必须用 `initialization_script_for_all_frames`。
///
/// ── 为什么是「反复摘」而不是「摘一次」 ────────────────────────
/// 注入不止一次：每次 iframe 重新加载（登录中途跳转回来、语言切换）外壳都会
/// 再插一遍，且注入方先判断「有没有这个 id」——所以我们必须持续盯着并移除。
///
/// ── 边界 ──────────────────────────────────────────────────
///   1. 只在 `workbuddy.ai` 域名上动手：登录窗口会跳到 accounts.google.com /
///      github.com，那些页面不该被注入任何东西。
///   2. 只移除那一个 id 的 style，不碰别的节点，也不改 `switchTab` 行为。
pub(super) fn social_restore_script() -> String {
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

/// WorkBuddy 国际版启用「恢复 Google / GitHub 入口」时额外放行的第三方身份提供方域名。
///
/// 恢复出来的按钮会触发顶层跳转（`window.parent.location.href = url`），
/// 必须同步放行授权站点与常规静态资源域，否则点击后会因导航被拦而白屏。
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

pub(super) fn is_social_identity_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    SOCIAL_IDENTITY_HOSTS
        .iter()
        .any(|item| host == *item || host.ends_with(&format!(".{item}")))
}

/// 内嵌固定登录窗口（非插件动态流程）的域名允许策略，由调用方显式传入。
///
/// 动态插件登录全部走 `DynamicNavigation`；此处仅服务仍保留在 `embedded.rs`
/// 中的三个调用入口（AutoClaw 国际版 OAuth、KukuAI 短信登录、DeepSeek 网页登录），
/// 不再维护硬编码多提供商大表或默认回退白名单。
#[derive(Clone, Copy)]
pub(super) enum HostPolicy {
    /// 不限制 HTTP(S) 主机（AutoClaw 国际版含本机回环回调；KukuAI 百度通行证跳转链路）。
    Unrestricted,
    /// 仅放行 DeepSeek 官方网页登录域名（委托给 `deepseek_login::allowed`）。
    DeepSeek,
}

/// 按调用方显式指定的策略判定该 URL 是否允许在内嵌固定登录窗口中导航。
pub(super) fn host_allowed(url: &url::Url, policy: HostPolicy) -> bool {
    match policy {
        HostPolicy::DeepSeek => {
            url.as_str() == "about:blank" || crate::deepseek_login::allowed(url)
        }
        HostPolicy::Unrestricted => match url.scheme() {
            "about" | "data" | "https" | "http" => true,
            // 非 http(s) 的其它协议一律拒绝（除了上面的 about / data）：
            // 白名单之外的自定义协议在 WebView2 里会被交给系统处理，不该由登录页触发
            _ => false,
        },
    }
}
