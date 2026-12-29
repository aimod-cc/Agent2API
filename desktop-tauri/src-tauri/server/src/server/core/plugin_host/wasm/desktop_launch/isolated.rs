//! 本机桌面端独立窗口多开（首期支持 Windows 本机新版 Antigravity 桌面端）。
//!
//! 隔离边界：
//! - Electron 窗口缓存、单实例锁、内置浏览器会话落入每账号独立的 `user-data` 目录；
//! - 用户主目录重定向到该账号独立的 `home` 目录，并通过 `WSL_INTEROP=1` 启用文件令牌模式，
//!   将登录凭证写入 `<home>/.gemini/jetski-standalone-oauth-token`，彻底不碰 Windows 凭据管理器；
//! - 通过 Windows 目录联接（NTFS Junction）将 `<home>/.gemini/config` 实时指向主环境的
//!   `%USERPROFILE%/.gemini/config`，并同步共享外层 `GEMINI.md` / `AGENTS.md`，让技能、规则、
//!   插件与 MCP 配置在主副窗口之间实时共用；
//! - 对话记录、后台守护进程端口、运行态均位于各自的 `<home>/.gemini/antigravity`，互不串号；
//! - 保留真实的 `APPDATA` / `LOCALAPPDATA` 并按需继承常见开发工具配置环境变量，减少对副窗口终端的影响。

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::declaration::{Client, CredentialPlan};
use super::{paths, windows};
use crate::server::core::agents::files;

const INSTANCES_SUBDIR: &str = "desktop-instances";
const STANDALONE_TOKEN_FILE: &str = "jetski-standalone-oauth-token";
const UNIFIED_SESSION_FLAG: &str = "antigravity-unified-session";
const INSTANCE_META_FILE: &str = "instance.json";
const SHARED_OUTER_RULE_FILES: &[&str] = &["GEMINI.md", "AGENTS.md"];

#[derive(Clone, Debug)]
pub struct IsolatedProfile {
    pub root: PathBuf,
    pub user_data_dir: PathBuf,
    pub home_dir: PathBuf,
    pub gemini_dir: PathBuf,
    pub token_path: PathBuf,
    pub unified_session_path: PathBuf,
    pub config_junction: PathBuf,
    pub meta_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceMeta {
    pub version: u32,
    pub provider: String,
    pub client: String,
    pub label: String,
    pub account: String,
    pub executable: String,
    pub user_data_dir: String,
    pub home_dir: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RunningIsolatedClient {
    pub client: String,
    pub label: String,
}

/// 当前是否支持对该本机客户端执行独立窗口多开。
pub fn supported(provider: &str, client: &Client) -> bool {
    cfg!(windows)
        && provider == "antigravity"
        && client.id == "classic"
        && client.platform == "windows"
        && !client.switch_only
}

pub fn instances_root() -> PathBuf {
    crate::paths::config_dir()
        .join("runtime")
        .join(INSTANCES_SUBDIR)
}

pub fn normalize_dir_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    let unified = if cfg!(windows) {
        stripped.replace('/', "\\").to_ascii_lowercase()
    } else {
        stripped.to_string()
    };
    unified.trim_end_matches(['\\', '/']).to_string()
}

pub fn profile_for(provider: &str, client: &str, account: &str) -> Result<IsolatedProfile, String> {
    if !super::declaration::identifier(provider)
        || !super::declaration::identifier(client)
        || !super::declaration::text(account, 512)
    {
        return Err("独立窗口参数无效".into());
    }
    let digest = format!("{:x}", Sha256::digest(account.as_bytes()));
    let root = instances_root()
        .join(provider)
        .join(client)
        .join(&digest[..24]);
    let root = paths::checked(&root, true)?;
    let user_data_dir = root.join("user-data");
    let home_dir = root.join("home");
    let gemini_dir = home_dir.join(".gemini");
    let token_path = gemini_dir.join(STANDALONE_TOKEN_FILE);
    let unified_session_path = gemini_dir.join(UNIFIED_SESSION_FLAG);
    let config_junction = gemini_dir.join("config");
    let meta_path = root.join(INSTANCE_META_FILE);
    Ok(IsolatedProfile {
        root,
        user_data_dir,
        home_dir,
        gemini_dir,
        token_path,
        unified_session_path,
        config_junction,
        meta_path,
    })
}

/// 从进程命令行中提取 `--user-data-dir` 指向的路径。
pub fn extract_user_data_dir(cmd: &[OsString]) -> Option<PathBuf> {
    const PREFIX: &str = "--user-data-dir=";
    let mut iter = cmd.iter().skip(1);
    while let Some(raw) = iter.next() {
        let arg = raw.to_string_lossy();
        let value = if let Some(rest) = arg.strip_prefix(PREFIX) {
            Some(rest.to_string())
        } else if arg.eq_ignore_ascii_case("--user-data-dir") {
            iter.next().map(|next| next.to_string_lossy().into_owned())
        } else if arg
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
        {
            arg.get(PREFIX.len()..).map(str::to_string)
        } else {
            None
        };
        if let Some(value) = value {
            let trimmed = value.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    None
}

/// 判断命令行中的 `--user-data-dir` 是否位于 Agent2API 托管的多开隔离根目录下。
pub fn is_managed_user_data_arg(cmd: &[OsString]) -> bool {
    is_under_root(cmd, &instances_root())
}

fn is_under_root(cmd: &[OsString], root: &Path) -> bool {
    let Some(dir) = extract_user_data_dir(cmd) else {
        return false;
    };
    let dir_key = normalize_dir_key(&dir);
    let root_key = normalize_dir_key(root);
    if root_key.is_empty() || dir_key.len() <= root_key.len() {
        return false;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    dir_key.starts_with(&root_key) && dir_key.as_bytes().get(root_key.len()) == Some(&(sep as u8))
}

/// 组装传给独立窗口的启动参数：固定前置 `--user-data-dir`，过滤用户参数里的重复 `--user-data-dir`。
pub fn sanitized_launch_args(profile: &IsolatedProfile, extra_args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(extra_args.len() + 1);
    out.push(format!("--user-data-dir={}", profile.user_data_dir.display()));
    let mut skip_next = false;
    for arg in extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if lower == "--user-data-dir" {
            skip_next = true;
            continue;
        }
        if lower.starts_with("--user-data-dir=") {
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// 组装独立窗口的环境变量：隔离主目录并启用文件令牌模式，同时尽量保留常用开发工具的真实配置路径。
pub fn launch_env(profile: &IsolatedProfile) -> Vec<(String, String)> {
    let real_home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    launch_env_with_real_home(profile, real_home.as_deref())
}

fn launch_env_with_real_home(
    profile: &IsolatedProfile,
    real_home: Option<&Path>,
) -> Vec<(String, String)> {
    let home_str = profile.home_dir.to_string_lossy().into_owned();
    let mut env = vec![
        ("USERPROFILE".into(), home_str.clone()),
        ("HOME".into(), home_str.clone()),
        ("WSL_INTEROP".into(), "1".into()),
        ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
    ];
    if cfg!(windows) && home_str.len() >= 3 && home_str.as_bytes()[1] == b':' {
        env.push(("HOMEDRIVE".into(), home_str[..2].to_string()));
        env.push(("HOMEPATH".into(), home_str[2..].to_string()));
    }
    if let Some(real_home) = real_home {
        // 仅在宿主环境尚未显式配置、且主目录真实存在对应配置或缓存时补充，避免副窗口终端丢失常用工具配置。
        let preserved_files = [
            ("GIT_CONFIG_GLOBAL", ".gitconfig"),
            ("NPM_CONFIG_USERCONFIG", ".npmrc"),
        ];
        for (var, rel) in preserved_files {
            if std::env::var_os(var).is_none() {
                let candidate = real_home.join(rel);
                if candidate.is_file() {
                    env.push((var.into(), candidate.to_string_lossy().into_owned()));
                }
            }
        }
        let preserved_dirs = [
            ("CARGO_HOME", ".cargo"),
            ("RUSTUP_HOME", ".rustup"),
            ("GOPATH", "go"),
            ("GRADLE_USER_HOME", ".gradle"),
        ];
        for (var, rel) in preserved_dirs {
            if std::env::var_os(var).is_none() {
                let candidate = real_home.join(rel);
                if candidate.is_dir() {
                    env.push((var.into(), candidate.to_string_lossy().into_owned()));
                }
            }
        }
    }
    env
}

/// 将 `<isolated_home>/.gemini/config` 实时目录联接到主环境的 `%USERPROFILE%/.gemini/config`，
/// 并同步共享主环境外层的全局规则文件（`GEMINI.md` / `AGENTS.md`）。
/// 这样两边修改技能、规则、插件或 MCP 配置都会立即互相生效；登录态与对话仍完全隔离。
pub fn ensure_shared_config_junction(profile: &IsolatedProfile) -> Result<(), String> {
    std::fs::create_dir_all(&profile.user_data_dir).map_err(|_| "无法创建独立窗口数据目录")?;
    std::fs::create_dir_all(&profile.gemini_dir).map_err(|_| "无法创建独立窗口配置目录")?;
    #[cfg(windows)]
    {
        let Some(real_home) = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        else {
            return Ok(());
        };
        let real_gemini = real_home.join(".gemini");
        let real_config = real_gemini.join("config");
        if !real_config.exists() {
            let _ = std::fs::create_dir_all(&real_config);
        }
        if real_config.is_dir() {
            ensure_junction(&profile.config_junction, &real_config)?;
        }
        sync_shared_outer_rules(&real_gemini, &profile.gemini_dir);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

#[cfg(windows)]
fn sync_shared_outer_rules(real_gemini: &Path, isolated_gemini: &Path) {
    for name in SHARED_OUTER_RULE_FILES {
        let source = real_gemini.join(name);
        let dest = isolated_gemini.join(name);
        let _ = sync_shared_rule_file(&source, &dest);
    }
}

#[cfg(windows)]
fn same_windows_file(a: &Path, b: &Path) -> bool {
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    use std::os::windows::io::AsRawHandle;

    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let mut info_a = BY_HANDLE_FILE_INFORMATION::default();
    let mut info_b = BY_HANDLE_FILE_INFORMATION::default();
    let ok_a = unsafe { GetFileInformationByHandle(HANDLE(fa.as_raw_handle()), &mut info_a).is_ok() };
    let ok_b = unsafe { GetFileInformationByHandle(HANDLE(fb.as_raw_handle()), &mut info_b).is_ok() };
    ok_a
        && ok_b
        && info_a.dwVolumeSerialNumber == info_b.dwVolumeSerialNumber
        && info_a.nFileIndexHigh == info_b.nFileIndexHigh
        && info_a.nFileIndexLow == info_b.nFileIndexLow
}

#[cfg(windows)]
fn sync_shared_rule_file(source: &Path, dest: &Path) -> Result<(), String> {
    let source = strip_verbatim(source);
    let dest = strip_verbatim(dest);
    let source_is_file = std::fs::metadata(&source).is_ok_and(|meta| meta.is_file());
    if !source_is_file {
        // 主环境外层已移除或移入 config 目录时，清理悬空的旧符号链接，避免残留无效链接。
        if let Ok(meta) = std::fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() && !dest.exists() {
                let _ = std::fs::remove_file(&dest);
            }
        }
        return Ok(());
    }
    if let Ok(meta) = std::fs::symlink_metadata(&dest) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            return Ok(());
        }
        if same_windows_file(&source, &dest) {
            return Ok(());
        }
        let _ = std::fs::remove_file(&dest);
    }
    // 优先使用文件符号链接（编辑器原子替换保存也不会断链，需开启开发者模式或具备链接权限）；
    // 其次使用同卷 NTFS 硬链接（免管理员权限，实时共享同一份文件内容）；
    // 跨盘且无符号链接权限时降级为按内容同步复制，保证多开窗口仍可加载全局规则。
    if std::os::windows::fs::symlink_file(&source, &dest).is_ok() {
        return Ok(());
    }
    if std::fs::hard_link(&source, &dest).is_ok() {
        return Ok(());
    }
    let _ = std::fs::copy(&source, &dest);
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & 0x400 != 0)
}

#[cfg(windows)]
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix("\\\\?\\").unwrap_or(&text))
}

#[cfg(windows)]
fn ensure_junction(link: &Path, target: &Path) -> Result<(), String> {
    let link = strip_verbatim(link);
    let target = strip_verbatim(target);
    let target_canonical = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    match std::fs::symlink_metadata(&link) {
        Ok(_) => {
            if is_reparse_point(&link) {
                if let Ok(existing_target) = std::fs::canonicalize(&link) {
                    if normalize_dir_key(&existing_target) == normalize_dir_key(&target_canonical) {
                        return Ok(());
                    }
                }
                // 失效或指向旧路径的联接：仅移除联接点本身，绝不递归删除目标目录内容。
                let _ = std::fs::remove_dir(&link);
            } else {
                // 已存在普通实体目录时保持不动，避免破坏用户已有本地数据。
                return Ok(());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Ok(()),
    }
    use std::os::windows::process::CommandExt;
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "New-Item -ItemType Junction -Path $env:AG_JUNC_LINK -Target $env:AG_JUNC_TARGET | Out-Null",
        ])
        .env("AG_JUNC_LINK", &link)
        .env("AG_JUNC_TARGET", &target)
        .creation_flags(0x08000000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if status.is_ok_and(|code| code.success()) && is_reparse_point(&link) {
        return Ok(());
    }
    // 非 NTFS 卷等极端场景下无法创建目录联接时，降级跳过共享而不是阻塞启动。
    Ok(())
}

/// 将插件准备好的 `oauth` 凭证写入独立目录的文件令牌槽，不触碰 Windows 系统凭据库。
pub fn write_isolated_credentials(
    profile: &IsolatedProfile,
    plan: &CredentialPlan,
    provider: &str,
    client: &Client,
    account: &str,
    executable: &Path,
) -> Result<(), String> {
    let oauth_change = plan
        .changes
        .iter()
        .find(|change| change.resource == "oauth")
        .ok_or("插件未提供独立窗口所需的登录凭证")?;
    if !oauth_change.value.is_object() {
        return Err("插件准备的登录凭证格式无效".into());
    }
    paths::checked(&profile.token_path, true)?;
    paths::checked(&profile.unified_session_path, true)?;
    std::fs::create_dir_all(&profile.gemini_dir).map_err(|_| "无法创建独立窗口凭证目录")?;

    // 清理统一会话标记，确保新版 Antigravity 桌面端严格读取 jetski-standalone-oauth-token。
    if profile.unified_session_path.exists() {
        let _ = std::fs::remove_file(&profile.unified_session_path);
    }

    let encoded = Zeroizing::new(
        serde_json::to_vec(&oauth_change.value).map_err(|_| "独立窗口登录凭证无法编码")?,
    );
    files::write_atomic(&profile.token_path, &encoded)?;

    let meta = InstanceMeta {
        version: 1,
        provider: provider.to_string(),
        client: client.id.clone(),
        label: client.label.clone(),
        account: account.to_string(),
        executable: executable.display().to_string(),
        user_data_dir: profile.user_data_dir.display().to_string(),
        home_dir: profile.home_dir.display().to_string(),
        updated_at: chrono::Utc::now().timestamp_millis(),
    };
    let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|_| "独立窗口记录无法编码")?;
    files::write_atomic(&profile.meta_path, &meta_bytes)?;
    Ok(())
}

/// 扫描某提供商当前实际存活的独立多开窗口，返回 `account_id -> 客户端列表`。
pub fn running_accounts_for(provider: &str) -> HashMap<String, Vec<RunningIsolatedClient>> {
    let mut out: HashMap<String, Vec<RunningIsolatedClient>> = HashMap::new();
    if !cfg!(windows) || !super::declaration::identifier(provider) {
        return out;
    }
    let root = instances_root();
    let provider_dir = root.join(provider);
    if !provider_dir.is_dir() {
        return out;
    }
    let metas = collect_metas(&provider_dir);
    if metas.is_empty() {
        return out;
    }
    let active_dirs = windows::running_isolated_dirs(&root);
    if active_dirs.is_empty() {
        return out;
    }
    for meta in metas {
        let key = normalize_dir_key(Path::new(&meta.user_data_dir));
        if !active_dirs.contains(&key) {
            continue;
        }
        let list = out.entry(meta.account).or_default();
        if !list.iter().any(|item| item.client == meta.client) {
            list.push(RunningIsolatedClient {
                client: meta.client,
                label: meta.label,
            });
        }
    }
    out
}

fn collect_metas(provider_dir: &Path) -> Vec<InstanceMeta> {
    let mut result = Vec::new();
    let Ok(clients) = std::fs::read_dir(provider_dir) else {
        return result;
    };
    for client_entry in clients.flatten() {
        let client_path = client_entry.path();
        if !client_path.is_dir() {
            continue;
        }
        let Ok(profiles) = std::fs::read_dir(&client_path) else {
            continue;
        };
        for profile_entry in profiles.flatten() {
            let meta_path = profile_entry.path().join(INSTANCE_META_FILE);
            if !meta_path.is_file() {
                continue;
            }
            let Ok(Some(bytes)) = files::read_limited(&meta_path, 64 * 1024) else {
                continue;
            };
            if let Ok(meta) = serde_json::from_slice::<InstanceMeta>(&bytes) {
                if meta.version == 1 && !meta.account.is_empty() && !meta.user_data_dir.is_empty() {
                    result.push(meta);
                }
            }
        }
    }
    result
}

/// 关闭指定账号对应的独立多开窗口（绝不影响主窗口和其他多开窗口）。
pub fn close_instance(
    executable: &Path,
    provider: &str,
    client: &str,
    account: &str,
) -> Result<Value, String> {
    let profile = profile_for(provider, client, account)?;
    let _lock = super::lock::isolated_lock(&profile.root)?;
    let closed = windows::close_isolated(executable, &profile.user_data_dir)?;
    Ok(json!({
        "ok": true,
        "closed": closed,
        "running": false,
    }))
}

/// 将指定账号对应的独立多开窗口恢复并置于前台。
pub fn focus_instance(
    executable: &Path,
    provider: &str,
    client: &str,
    account: &str,
) -> Result<Value, String> {
    let profile = profile_for(provider, client, account)?;
    let focused = windows::focus_isolated(executable, &profile.user_data_dir)?;
    if !focused {
        return Err("未检测到该账号正在运行的独立窗口".into());
    }
    Ok(json!({
        "ok": true,
        "focused": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::declaration::Change;

    #[test]
    fn extracts_user_data_dir_from_equals_and_split_forms() {
        let eq = vec![
            OsString::from("Antigravity.exe"),
            OsString::from(r#"--user-data-dir="C:\Data\desktop-instances\a\user-data""#),
        ];
        assert_eq!(
            extract_user_data_dir(&eq),
            Some(PathBuf::from(r"C:\Data\desktop-instances\a\user-data"))
        );

        let split = vec![
            OsString::from("Antigravity.exe"),
            OsString::from("--user-data-dir"),
            OsString::from(r"C:\Data\desktop-instances\b\user-data"),
        ];
        assert_eq!(
            extract_user_data_dir(&split),
            Some(PathBuf::from(r"C:\Data\desktop-instances\b\user-data"))
        );

        let none = vec![OsString::from("Antigravity.exe"), OsString::from("--foo")];
        assert_eq!(extract_user_data_dir(&none), None);

        // 回归用例（#1160）：参数第 16 字节落在中文多字节字符内部时不得 panic，
        // 且混合大小写前缀与中文路径应正常解析。
        let cn_at_15_18 = r"D:\工作目录池\app.exe";
        assert!(!cn_at_15_18.is_char_boundary(16));
        let cn_at_14_17 = r"C:\a\工作目池\demo";
        assert!(!cn_at_14_17.is_char_boundary(16));
        let multibyte_at_16 = vec![
            OsString::from("other.exe"),
            OsString::from(cn_at_15_18),
            OsString::from(cn_at_14_17),
        ];
        assert_eq!(extract_user_data_dir(&multibyte_at_16), None);

        let mixed_case_cn = vec![
            OsString::from("Antigravity.exe"),
            OsString::from(cn_at_15_18),
            OsString::from(r#"--User-Data-Dir="C:\用户数据\池\user-data""#),
        ];
        assert_eq!(
            extract_user_data_dir(&mixed_case_cn),
            Some(PathBuf::from(r"C:\用户数据\池\user-data"))
        );

        let empty_value = vec![
            OsString::from("Antigravity.exe"),
            OsString::from("--USER-DATA-DIR="),
        ];
        assert_eq!(extract_user_data_dir(&empty_value), None);
    }

    #[test]
    fn distinguishes_managed_user_data_dir_from_unrelated_profiles() {
        let root = Path::new(if cfg!(windows) {
            r"C:\Users\demo\.agent2api\runtime\desktop-instances"
        } else {
            "/home/demo/.agent2api/runtime/desktop-instances"
        });
        let inside = vec![
            OsString::from("Antigravity.exe"),
            OsString::from(format!(
                "--user-data-dir={}",
                root.join("antigravity").join("classic").join("abc").join("user-data").display()
            )),
        ];
        assert!(is_under_root(&inside, root));

        let sibling = vec![
            OsString::from("Antigravity.exe"),
            OsString::from(format!("--user-data-dir={}2/user-data", root.display())),
        ];
        assert!(!is_under_root(&sibling, root));

        let primary = vec![OsString::from("Antigravity.exe")];
        assert!(!is_under_root(&primary, root));
    }

    #[test]
    fn sanitizes_extra_args_without_allowing_user_data_dir_override() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        let profile = IsolatedProfile {
            root: root.clone(),
            user_data_dir: root.join("user-data"),
            home_dir: root.join("home"),
            gemini_dir: root.join("home").join(".gemini"),
            token_path: root.join("home").join(".gemini").join(STANDALONE_TOKEN_FILE),
            unified_session_path: root.join("home").join(".gemini").join(UNIFIED_SESSION_FLAG),
            config_junction: root.join("home").join(".gemini").join("config"),
            meta_path: root.join(INSTANCE_META_FILE),
        };
        let extra = vec![
            "--remote-debugging-port=0".into(),
            "--user-data-dir=C:\\evil".into(),
            "--user-data-dir".into(),
            "C:\\evil2".into(),
            "--disable-gpu".into(),
        ];
        let args = sanitized_launch_args(&profile, &extra);
        assert_eq!(
            args,
            vec![
                format!("--user-data-dir={}", profile.user_data_dir.display()),
                "--remote-debugging-port=0".into(),
                "--disable-gpu".into(),
            ]
        );
    }

    #[test]
    fn writes_isolated_token_clears_unified_flag_and_records_meta() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        let home_dir = root.join("home");
        let gemini_dir = home_dir.join(".gemini");
        std::fs::create_dir_all(&gemini_dir).expect("mkdir");
        let unified_flag = gemini_dir.join(UNIFIED_SESSION_FLAG);
        std::fs::write(&unified_flag, b"1").expect("seed unified flag");

        let profile = IsolatedProfile {
            root: root.clone(),
            user_data_dir: root.join("user-data"),
            home_dir: home_dir.clone(),
            gemini_dir,
            token_path: home_dir.join(".gemini").join(STANDALONE_TOKEN_FILE),
            unified_session_path: unified_flag.clone(),
            config_junction: home_dir.join(".gemini").join("config"),
            meta_path: root.join(INSTANCE_META_FILE),
        };
        let plan = CredentialPlan {
            version: 1,
            client: "classic".into(),
            expect: json!({}),
            changes: vec![
                Change {
                    resource: "oauth".into(),
                    value: json!({
                        "token": {
                            "access_token": "ya29.test",
                            "token_type": "Bearer",
                            "refresh_token": "1//test",
                            "expiry": "2099-01-01T00:00:00Z"
                        },
                        "auth_method": "consumer",
                        "id_token_email": "demo@example.com"
                    }),
                },
                Change {
                    resource: "unified_session".into(),
                    value: Value::Bool(false),
                },
                Change {
                    resource: "unified_oauth".into(),
                    value: Value::Null,
                },
            ],
        };
        let client = Client {
            id: "classic".into(),
            label: "Antigravity".into(),
            platform: "windows".into(),
            executables: vec!["Antigravity.exe".into()],
            locations: Vec::new(),
            identity: super::super::declaration::Identity::ElfExecutable,
            switch_only: false,
            hot_switch: None,
            proxy_launch: None,
            resources: Vec::new(),
        };
        write_isolated_credentials(
            &profile,
            &plan,
            "antigravity",
            &client,
            "acc-demo",
            Path::new(if cfg!(windows) { r"C:\Apps\Antigravity.exe" } else { "/bin/antigravity" }),
        )
        .expect("write isolated credentials");

        assert!(!unified_flag.exists());
        let written: Value = serde_json::from_slice(&std::fs::read(&profile.token_path).expect("read token"))
            .expect("parse token");
        assert_eq!(written["token"]["access_token"], "ya29.test");
        assert_eq!(written["id_token_email"], "demo@example.com");

        let meta: InstanceMeta = serde_json::from_slice(&std::fs::read(&profile.meta_path).expect("read meta"))
            .expect("parse meta");
        assert_eq!(meta.account, "acc-demo");
        assert_eq!(meta.client, "classic");
    }

    #[cfg(windows)]
    #[test]
    fn creates_and_reuses_windows_config_junction_safely() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        let target = root.join("real-config");
        std::fs::create_dir_all(&target).expect("mkdir target");
        std::fs::write(target.join("config.json"), b"{\"theme\":\"dark\"}").expect("seed target");

        let link = root.join("isolated-gemini").join("config");
        std::fs::create_dir_all(link.parent().unwrap()).expect("mkdir parent");
        ensure_junction(&link, &target).expect("create junction");
        assert!(is_reparse_point(&link));
        assert_eq!(
            std::fs::read_to_string(link.join("config.json")).expect("read through junction"),
            "{\"theme\":\"dark\"}"
        );
        // 幂等重入
        ensure_junction(&link, &target).expect("idempotent reuse");
        // 安全卸载联接点，不影响原目录内容
        std::fs::remove_dir(&link).expect("unlink junction");
        assert!(!link.exists());
        assert!(target.join("config.json").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn shares_outer_global_rule_files_and_resyncs_after_atomic_replace() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = strip_verbatim(&std::fs::canonicalize(dir.path()).expect("canonical"));
        let real_gemini = root.join("real-gemini");
        let isolated_gemini = root.join("isolated-gemini");
        std::fs::create_dir_all(&real_gemini).expect("mkdir real");
        std::fs::create_dir_all(&isolated_gemini).expect("mkdir isolated");

        // 外层不存在规则文件时，不得凭空创建
        sync_shared_outer_rules(&real_gemini, &isolated_gemini);
        assert!(!isolated_gemini.join("GEMINI.md").exists());
        assert!(!isolated_gemini.join("AGENTS.md").exists());

        // 创建外层 GEMINI.md 后，应实时链接共享
        let src = real_gemini.join("GEMINI.md");
        let dst = isolated_gemini.join("GEMINI.md");
        std::fs::write(&src, "rule-v1").expect("write v1");
        sync_shared_outer_rules(&real_gemini, &isolated_gemini);
        assert!(same_windows_file(&src, &dst));
        assert_eq!(std::fs::read_to_string(&dst).expect("read v1"), "rule-v1");

        // 直接覆写时，另一侧立即同步可见
        std::fs::write(&src, "rule-v2").expect("write v2");
        assert_eq!(std::fs::read_to_string(&dst).expect("read v2"), "rule-v2");

        // 模拟编辑器原子替换导致硬链接断开后，下次同步自动重新挂回同一文件
        let tmp = real_gemini.join("GEMINI.md.tmp");
        std::fs::write(&tmp, "rule-v3-atomic").expect("write tmp");
        std::fs::remove_file(&src).expect("rm old src");
        std::fs::rename(&tmp, &src).expect("rename tmp");
        sync_shared_outer_rules(&real_gemini, &isolated_gemini);
        assert!(same_windows_file(&src, &dst));
        assert_eq!(std::fs::read_to_string(&dst).expect("read v3"), "rule-v3-atomic");
    }
}
