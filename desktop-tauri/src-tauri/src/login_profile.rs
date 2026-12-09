//! 每次网页登录独享一个隔离的浏览器存储环境。
//!
//! 共用默认存储就等于共用登录态：添加第二个账号时官方登录页会直接把上一个账号
//! 放行过去，用户没有机会换账号，且在内嵌窗口中无法手动清理 Cookie。
//!
//! 各平台底层 WebView 的隔离机制不同，统一由 [`LoginProfile::apply`] 收口：
//! - **Windows（WebView2）/ Linux（WebKitGTK）**：每次登录在系统临时目录下新建
//!   随机目录并传给 `.data_directory(...)`，窗口销毁后后台重试删除。刻意不在
//!   Windows 上开 `incognito(true)`，避免 WebView2 的 InPrivate 模式被部分第三方
//!   身份提供方判为不支持登录的浏览器；独立数据目录本身已提供完整 Cookie/存储隔离。
//! - **macOS（WKWebView）**：`wry` 在 macOS 上会忽略 `data_directory`；若既不设
//!   `incognito(true)` 也不设 `data_store_identifier`，`WKWebView` 会回退到全局共享
//!   且持久化的 `WKWebsiteDataStore::defaultDataStore()`，导致换号登录时一直带着
//!   上一个账号的 Cookie 且删不掉。因此 macOS 改为 `.incognito(true)`（底层为每次
//!   新建的内存态 `WKWebsiteDataStore::nonPersistentDataStore()`）：兼容 macOS
//!   10.15+ 全版本、窗口销毁即自动释放且不产生磁盘残留目录，也无需再建临时目录。

#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;
#[cfg(not(target_os = "macos"))]
use std::time::Duration;

use tauri::{Manager, Runtime, WebviewWindowBuilder};

/// 删除目录的尝试次数与间隔（WebView2 / WebKitGTK 关窗后要过一小段时间才释放目录句柄）
#[cfg(not(target_os = "macos"))]
const CLEANUP_ATTEMPTS: usize = 40;
#[cfg(not(target_os = "macos"))]
const CLEANUP_INTERVAL: Duration = Duration::from_millis(250);

pub struct LoginProfile {
    #[cfg(not(target_os = "macos"))]
    path: PathBuf,
}

impl LoginProfile {
    pub fn new() -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self {})
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut random = [0u8; 8];
            getrandom::getrandom(&mut random)
                .map_err(|_| "生成独立登录环境标识失败".to_string())?;
            let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            let path = std::env::temp_dir().join(format!("agent2api-login-{suffix}"));
            std::fs::create_dir_all(&path)
                .map_err(|error| format!("创建独立登录环境失败: {error}"))?;
            Ok(Self { path })
        }
    }

    /// 把本次登录的隔离存储配置应用到内嵌登录窗口构建器。
    pub fn apply<'a, R: Runtime, M: Manager<R>>(
        &self,
        builder: WebviewWindowBuilder<'a, R, M>,
    ) -> WebviewWindowBuilder<'a, R, M> {
        #[cfg(target_os = "macos")]
        {
            builder.incognito(true)
        }
        #[cfg(target_os = "windows")]
        {
            let builder = builder.data_directory(self.path.clone());
            if !crate::graphics::hardware_acceleration_active() {
                builder.additional_browser_args(&crate::graphics::windows_browser_args(false))
            } else {
                builder
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            builder.data_directory(self.path.clone())
        }
    }
}

impl Drop for LoginProfile {
    fn drop(&mut self) {
        #[cfg(not(target_os = "macos"))]
        {
            let path = self.path.clone();
            // 在独立线程里重试删除：这里可能运行在 tokio 运行时上下文中，而删除要
            // 睡一会儿等 WebView2 释放句柄 —— 不阻塞调用方，也不依赖运行时的
            // spawn_blocking（应用退出时那条路径会 panic）。
            // 只删本次创建的目录（名字带随机串），清不掉时也只记一行日志：
            // 下次登录用的是新目录，残留一份旧登录态不会造成串号。
            std::thread::spawn(move || {
                for attempt in 0..CLEANUP_ATTEMPTS {
                    match std::fs::remove_dir_all(&path) {
                        Ok(()) => return,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                        Err(error) if attempt + 1 == CLEANUP_ATTEMPTS => {
                            eprintln!("[Login] 临时登录目录未能清理（不影响下次登录）: {error}");
                        }
                        Err(_) => std::thread::sleep(CLEANUP_INTERVAL),
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LoginProfile;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_profiles_use_distinct_temp_dirs_and_cleanup_on_drop() {
        let first = LoginProfile::new().expect("create first login profile");
        let second = LoginProfile::new().expect("create second login profile");
        let first_path = first.path.clone();
        let second_path = second.path.clone();

        assert_ne!(first_path, second_path);
        assert!(first_path.is_dir());
        assert!(second_path.is_dir());
        assert!(first_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("agent2api-login-")));

        drop(first);
        drop(second);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while (first_path.exists() || second_path.exists())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!first_path.exists(), "first temp login profile should be removed on drop");
        assert!(!second_path.exists(), "second temp login profile should be removed on drop");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_profile_creates_without_temp_dir() {
        let profile = LoginProfile::new().expect("create macOS login profile");
        drop(profile);
    }
}
