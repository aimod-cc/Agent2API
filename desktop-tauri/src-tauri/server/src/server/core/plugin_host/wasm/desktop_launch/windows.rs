#[cfg(windows)]
#[path = "windows/platform.rs"]
mod platform;
#[cfg(windows)]
pub use platform::*;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "linux")]
pub use platform::*;

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use std::path::{Path, PathBuf};
    use tokio_util::sync::CancellationToken;
    use super::super::declaration::HotSwitch;

    #[derive(Clone)]
    pub struct ServiceProcess { pub pid: u32, pub path: PathBuf, pub started: u64 }
    #[derive(Clone)]
    pub struct HotSwitchTargets { pub roots: Vec<ServiceProcess>, pub services: Vec<ServiceProcess> }
    pub enum HotSwitchRespawn { Ready, ClientClosed, Canceled, TimedOut }

    pub fn product(_: &Path) -> Result<(String, [u16; 3]), String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn verify_authenticode(_: &Path, _: &[String]) -> Result<(), String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn running_executables(_: &[String], _: bool) -> Result<Vec<PathBuf>, String> { Ok(Vec::new()) }
    pub fn running(_: &Path, _: bool) -> Result<bool, String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn running_has_args(_: &Path, _: &[String]) -> Result<bool, String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn hot_switch_targets(_: &Path, _: Option<&HotSwitch>) -> Result<Option<HotSwitchTargets>, String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn stop_hot_services(_: &Path, _: &HotSwitchTargets) -> Result<(), String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn wait_hot_services_respawn(_: &Path, _: &HotSwitch, _: &HotSwitchTargets, _: &CancellationToken) -> Result<HotSwitchRespawn, String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn close(_: &Path, _: bool) -> Result<(), String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn start(_: &Path, _: Option<&super::super::proxy::LaunchProxy>, _: &[String]) -> Result<(), String> { Err("当前平台尚未接通本机客户端启动".into()) }
    pub fn read_credential(_: &str) -> Result<Option<Credential>, String> { Err("当前平台尚未接通系统凭证写入".into()) }
    pub fn write_credential(_: &str, _: Option<&Credential>) -> Result<(), String> { Err("当前平台尚未接通系统凭证写入".into()) }
    pub fn running_isolated(_: &Path, _: &Path) -> Result<bool, String> { Ok(false) }
    pub fn running_isolated_dirs(_: &Path) -> std::collections::HashSet<String> { std::collections::HashSet::new() }
    pub fn close_isolated(_: &Path, _: &Path) -> Result<bool, String> { Err("当前平台暂不支持独立窗口多开".into()) }
    pub fn focus_isolated(_: &Path, _: &Path) -> Result<bool, String> { Err("当前平台暂不支持独立窗口多开".into()) }
    pub fn start_isolated(_: &Path, _: &Path, _: Option<&super::super::proxy::LaunchProxy>, _: &[String], _: &[(String, String)]) -> Result<(), String> { Err("当前平台暂不支持独立窗口多开".into()) }
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    pub struct Credential { pub username: String, pub bytes: Vec<u8>, pub persist: u32 }
    impl Drop for Credential {
        fn drop(&mut self) { use zeroize::Zeroize; self.bytes.zeroize(); }
    }
}
#[cfg(not(any(windows, target_os = "linux")))]
pub use platform::*;
