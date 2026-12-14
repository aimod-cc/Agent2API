//! Codex / ChatGPT 桌面端发现、进程树精准关闭、重启与双路代理注入的统一入口与跨平台构造逻辑。

use std::path::{Path, PathBuf};

use serde::Serialize;

#[cfg(target_os = "macos")]
use super::desktop_mac;
#[cfg(windows)]
use super::desktop_win;

pub const PROXY_ENV_KEYS: [&str; 8] = [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1";
pub const CHROMIUM_PROXY_BYPASS: &str = "localhost;127.0.0.1;[::1]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyInjectMode {
    /// 账号未配置代理且未强制直连：保留系统默认网络配置。
    Inherit,
    /// 明确不使用代理 / 直连：清空代理环境变量，设置 `no_proxy=*`，并传入 `--no-proxy-server`。
    Direct,
    /// 启用账号或代理池 HTTP 代理：环境变量 + Chromium 参数双路注入。
    Proxy {
        url: String,
        label: String,
        address: String,
    },
}

impl ProxyInjectMode {
    #[cfg(test)]
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Direct => "direct",
            Self::Proxy { .. } => "proxy",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedDesktopClient {
    pub found: bool,
    pub kind: String,
    pub label: String,
    pub executable: Option<String>,
    pub package_family_name: Option<String>,
    pub app_id: Option<String>,
    pub execution_alias: Option<String>,
    pub package_version: Option<String>,
    pub running: bool,
    pub supports_proxy_launch: bool,
}

impl DetectedDesktopClient {
    pub fn not_found() -> Self {
        Self {
            found: false,
            kind: "none".to_string(),
            label: String::new(),
            executable: None,
            package_family_name: None,
            app_id: None,
            execution_alias: None,
            package_version: None,
            running: false,
            supports_proxy_launch: cfg!(any(windows, target_os = "macos")),
        }
    }
}

#[derive(Debug, Clone)]
pub enum DesktopTarget {
    #[cfg_attr(not(windows), allow(dead_code))]
    WindowsMsix {
        executable: PathBuf,
        install_root: PathBuf,
        package_family_name: String,
        app_id: String,
        execution_alias: Option<PathBuf>,
        version: String,
    },
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    CustomExecutable {
        executable: PathBuf,
    },
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    MacOsApp {
        app_path: PathBuf,
        executable: Option<PathBuf>,
        app_name: String,
    },
}

#[derive(Debug, Clone)]
pub struct LaunchPlan {
    pub proxy: ProxyInjectMode,
    pub codex_home_override: Option<PathBuf>,
    pub extra_args: Vec<String>,
}

impl LaunchPlan {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    pub fn needs_injection(&self) -> bool {
        !matches!(self.proxy, ProxyInjectMode::Inherit)
            || self.codex_home_override.is_some()
            || !self.extra_args.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct LaunchOutcome {
    pub method: &'static str,
    pub note: Option<String>,
}

pub fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

/// 将 `socks5h://` 规范化为 Chromium 支持的 `socks5://`。
pub fn normalize_chromium_proxy_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Some(rest) = trimmed
        .strip_prefix("socks5h://")
        .or_else(|| trimmed.strip_prefix("SOCKS5H://"))
    {
        format!("socks5://{rest}")
    } else {
        trimmed.to_string()
    }
}

fn is_chromium_proxy_flag(arg: &str) -> (bool, bool) {
    let lower = arg.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "--proxy-server" | "--proxy-pac-url" | "--proxy-bypass-list"
    ) {
        return (true, true);
    }
    if lower.starts_with("--proxy-server=")
        || lower.starts_with("--proxy-pac-url=")
        || lower.starts_with("--proxy-bypass-list=")
        || lower == "--no-proxy-server"
        || lower == "--proxy-auto-detect"
    {
        return (true, false);
    }
    (false, false)
}

/// 剥离原有代理冲突参数，再按本次代理模式追加目标 Chromium 参数。
pub fn build_chromium_args(extra_args: &[String], proxy: &ProxyInjectMode) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(extra_args.len() + 2);
    let mut skip_next = false;
    for arg in extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let (is_proxy, takes_value) = is_chromium_proxy_flag(arg);
        if is_proxy {
            skip_next = takes_value;
            continue;
        }
        cleaned.push(arg.clone());
    }
    match proxy {
        ProxyInjectMode::Proxy { url, .. } => {
            cleaned.push(format!(
                "--proxy-server={}",
                normalize_chromium_proxy_url(url)
            ));
            cleaned.push(format!("--proxy-bypass-list={CHROMIUM_PROXY_BYPASS}"));
        }
        ProxyInjectMode::Direct => {
            cleaned.push("--no-proxy-server".to_string());
        }
        ProxyInjectMode::Inherit => {}
    }
    cleaned
}

/// 构造启动目标进程时需要写入的环境变量（调用方应先清理 `PROXY_ENV_KEYS`）。
pub fn build_env_overrides(
    proxy: &ProxyInjectMode,
    codex_home_override: Option<&Path>,
) -> Vec<(String, String)> {
    let mut envs = Vec::new();
    match proxy {
        ProxyInjectMode::Proxy { url, .. } => {
            for key in [
                "http_proxy",
                "https_proxy",
                "all_proxy",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
            ] {
                envs.push((key.to_string(), url.clone()));
            }
            envs.push(("no_proxy".to_string(), DEFAULT_NO_PROXY.to_string()));
            envs.push(("NO_PROXY".to_string(), DEFAULT_NO_PROXY.to_string()));
        }
        ProxyInjectMode::Direct => {
            envs.push(("no_proxy".to_string(), "*".to_string()));
            envs.push(("NO_PROXY".to_string(), "*".to_string()));
        }
        ProxyInjectMode::Inherit => {}
    }
    if let Some(dir) = codex_home_override {
        envs.push(("CODEX_HOME".to_string(), dir.to_string_lossy().to_string()));
    }
    envs
}

/// 探测本机 Codex / ChatGPT 桌面端状态（只读，不启动或关闭任何进程）。
pub fn inspect_desktop_client(custom_executable: Option<&str>) -> DetectedDesktopClient {
    match resolve_target(custom_executable) {
        Ok(Some(target)) => describe_target(&target),
        _ => DetectedDesktopClient::not_found(),
    }
}

/// 解析客户端目标（若用户显式传入无效路径则返回错误）。
pub fn resolve_target(custom_executable: Option<&str>) -> Result<Option<DesktopTarget>, String> {
    if let Some(raw) = custom_executable.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_custom_target(raw).map(Some);
    }
    #[cfg(windows)]
    {
        Ok(desktop_win::discover_msix())
    }
    #[cfg(target_os = "macos")]
    {
        Ok(desktop_mac::discover_app())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Ok(None)
    }
}

fn expand_home_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return crate::server::core::system_info::home_dir().join(rest);
    }
    PathBuf::from(raw)
}

fn resolve_custom_target(raw: &str) -> Result<DesktopTarget, String> {
    if raw.chars().any(char::is_control) {
        return Err("客户端程序路径包含无效控制字符".to_string());
    }
    let path = expand_home_path(raw);
    #[cfg(target_os = "macos")]
    {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            && path.is_dir()
        {
            let executable = desktop_mac::resolve_bundle_executable(&path);
            let app_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Codex")
                .to_string();
            return Ok(DesktopTarget::MacOsApp {
                app_path: path,
                executable,
                app_name,
            });
        }
    }
    #[cfg(windows)]
    {
        let exists = std::fs::symlink_metadata(&path).is_ok();
        if !exists || path.is_dir() {
            return Err(format!("指定的客户端程序不存在：{}", path.display()));
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err("Windows 客户端程序路径必须是 .exe 可执行文件".to_string());
        }
        return Ok(DesktopTarget::CustomExecutable { executable: path });
    }
    #[cfg(not(windows))]
    {
        if !path.is_file() {
            return Err(format!("指定的客户端程序不存在：{}", path.display()));
        }
        Ok(DesktopTarget::CustomExecutable { executable: path })
    }
}

fn describe_target(target: &DesktopTarget) -> DetectedDesktopClient {
    match target {
        DesktopTarget::WindowsMsix {
            executable,
            package_family_name,
            app_id,
            execution_alias,
            version,
            ..
        } => DetectedDesktopClient {
            found: true,
            kind: "msix".to_string(),
            label: "ChatGPT / Codex 桌面端 (MSIX)".to_string(),
            executable: Some(executable.to_string_lossy().to_string()),
            package_family_name: Some(package_family_name.clone()),
            app_id: Some(app_id.clone()),
            execution_alias: execution_alias
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            package_version: Some(version.clone()),
            running: is_target_running(target),
            supports_proxy_launch: true,
        },
        DesktopTarget::CustomExecutable { executable } => DetectedDesktopClient {
            found: true,
            kind: "custom_exe".to_string(),
            label: executable
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("自定义 Codex 客户端")
                .to_string(),
            executable: Some(executable.to_string_lossy().to_string()),
            package_family_name: None,
            app_id: None,
            execution_alias: None,
            package_version: None,
            running: is_target_running(target),
            supports_proxy_launch: cfg!(any(windows, target_os = "macos")),
        },
        DesktopTarget::MacOsApp {
            app_path,
            executable,
            app_name,
        } => DetectedDesktopClient {
            found: true,
            kind: "macos_app".to_string(),
            label: format!("{app_name} 桌面端"),
            executable: Some(
                executable
                    .as_ref()
                    .unwrap_or(app_path)
                    .to_string_lossy()
                    .to_string(),
            ),
            package_family_name: None,
            app_id: None,
            execution_alias: None,
            package_version: None,
            running: is_target_running(target),
            supports_proxy_launch: true,
        },
    }
}

pub fn is_target_running(target: &DesktopTarget) -> bool {
    #[cfg(windows)]
    {
        !desktop_win::collect_target_processes(target).is_empty()
    }
    #[cfg(target_os = "macos")]
    {
        !desktop_mac::collect_target_pids(target).is_empty()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = target;
        false
    }
}

pub fn close_target(target: &DesktopTarget) -> Result<(), String> {
    #[cfg(windows)]
    {
        desktop_win::close_target(target)
    }
    #[cfg(target_os = "macos")]
    {
        desktop_mac::close_target(target)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = target;
        Ok(())
    }
}

pub fn launch_target(target: &DesktopTarget, plan: &LaunchPlan) -> Result<LaunchOutcome, String> {
    #[cfg(windows)]
    {
        desktop_win::launch_target(target, plan)
    }
    #[cfg(target_os = "macos")]
    {
        desktop_mac::launch_target(target, plan)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (target, plan);
        Err("当前平台暂不支持自动重启 Codex 客户端，请手动重新打开".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_chromium_args_stripping_conflicts_for_proxy_and_direct() {
        let extra = vec![
            "--remote-debugging-port=9222".to_string(),
            "--proxy-server".to_string(),
            "http://old:1234".to_string(),
            "--proxy-bypass-list=*.example.com".to_string(),
            "--no-proxy-server".to_string(),
            "--proxy-auto-detect".to_string(),
            "--proxy-pac-url=http://pac".to_string(),
            "--lang=zh-CN".to_string(),
        ];

        let with_proxy = build_chromium_args(
            &extra,
            &ProxyInjectMode::Proxy {
                url: "http://127.0.0.1:7890".to_string(),
                label: "Clash".to_string(),
                address: "127.0.0.1:7890".to_string(),
            },
        );
        assert_eq!(
            with_proxy,
            vec![
                "--remote-debugging-port=9222",
                "--lang=zh-CN",
                "--proxy-server=http://127.0.0.1:7890",
                "--proxy-bypass-list=localhost;127.0.0.1;[::1]",
            ]
        );

        let direct = build_chromium_args(&extra, &ProxyInjectMode::Direct);
        assert_eq!(
            direct,
            vec![
                "--remote-debugging-port=9222",
                "--lang=zh-CN",
                "--no-proxy-server",
            ]
        );

        let inherit = build_chromium_args(&extra, &ProxyInjectMode::Inherit);
        assert_eq!(
            inherit,
            vec!["--remote-debugging-port=9222", "--lang=zh-CN"]
        );

        assert_eq!(
            normalize_chromium_proxy_url("socks5h://127.0.0.1:1080"),
            "socks5://127.0.0.1:1080"
        );
    }

    #[test]
    fn builds_env_overrides_for_proxy_direct_and_inherit() {
        let envs = build_env_overrides(
            &ProxyInjectMode::Proxy {
                url: "http://127.0.0.1:7890".to_string(),
                label: "Local".to_string(),
                address: "127.0.0.1:7890".to_string(),
            },
            Some(Path::new(r"C:\Users\demo\.codex-alt")),
        );
        assert!(envs
            .iter()
            .any(|(k, v)| k == "HTTP_PROXY" && v == "http://127.0.0.1:7890"));
        assert!(envs
            .iter()
            .any(|(k, v)| k == "http_proxy" && v == "http://127.0.0.1:7890"));
        assert!(envs
            .iter()
            .any(|(k, v)| k == "ALL_PROXY" && v == "http://127.0.0.1:7890"));
        assert!(envs
            .iter()
            .any(|(k, v)| k == "NO_PROXY" && v == "localhost,127.0.0.1,::1"));
        assert!(envs
            .iter()
            .any(|(k, v)| k == "CODEX_HOME" && v == r"C:\Users\demo\.codex-alt"));

        let direct_envs = build_env_overrides(&ProxyInjectMode::Direct, None);
        assert_eq!(
            direct_envs,
            vec![
                ("no_proxy".to_string(), "*".to_string()),
                ("NO_PROXY".to_string(), "*".to_string()),
            ]
        );

        assert!(build_env_overrides(&ProxyInjectMode::Inherit, None).is_empty());
    }
}
