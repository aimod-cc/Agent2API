//! 官方 Antigravity CLI (`agy`) 发现、签名校验、版本探测与受控安装。
//! 仅运行未修改的官方 `agy` 可执行文件；Windows 额外校验 `Google LLC` 数字签名。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use tokio_util::sync::CancellationToken;

const MANIFEST_BASE: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/";
const MIN_VERSION: (u32, u32, u32) = (1, 4, 12);
const MAX_DOWNLOAD_BYTES: usize = 350 * 1024 * 1024;
const GOOGLE_SIGNER: &str = "Google LLC";

static INSTALLING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub(super) struct AgyBinary {
    pub path: PathBuf,
    pub source: &'static str,
    pub version: Option<String>,
}

pub(super) fn managed_dir() -> PathBuf {
    crate::paths::config_dir().join("tools").join("antigravity-cli")
}

pub(super) fn managed_path() -> PathBuf {
    managed_dir().join(if cfg!(windows) { "agy.exe" } else { "agy" })
}

pub(super) fn install_command_hint() -> &'static str {
    if cfg!(windows) {
        "irm https://antigravity.google/cli/install.ps1 | iex"
    } else {
        "curl -fsSL https://antigravity.google/cli/install.sh | bash"
    }
}

pub(super) fn platform_slug() -> Option<String> {
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    match std::env::consts::OS {
        "windows" => Some(format!("windows_{cpu}")),
        "macos" => Some(format!("darwin_{cpu}")),
        "linux" => Some(format!(
            "linux_{cpu}{}",
            if is_musl_linux() { "_musl" } else { "" }
        )),
        _ => None,
    }
}

fn is_musl_linux() -> bool {
    if cfg!(not(target_os = "linux")) {
        return false;
    }
    if cfg!(target_env = "musl") {
        return true;
    }
    Path::new("/lib/libc.musl-x86_64.so.1").exists()
        || Path::new("/lib/libc.musl-aarch64.so.1").exists()
}

pub(super) fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let first = trimmed.split_whitespace().next()?;
    let clean = first.split(['-', '+']).next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next()?.parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub(super) fn version_supported(raw: &str) -> bool {
    parse_version(raw).is_some_and(|version| version >= MIN_VERSION)
}

pub(super) fn check_executable(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("agy 路径必须是绝对路径".into());
    }
    let resolved = path
        .canonicalize()
        .map_err(|_| "指定的 agy 程序不存在或不可访问".to_string())?;
    if !resolved.is_file() {
        return Err("指定的 agy 路径不是普通可执行文件".into());
    }
    #[cfg(windows)]
    {
        let ext = resolved
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if !ext.eq_ignore_ascii_case("exe") {
            return Err("Windows 下仅允许运行官方签名的 agy.exe 可执行文件".into());
        }
        super::super::desktop_launch::windows::verify_authenticode(
            &resolved,
            &[GOOGLE_SIGNER.to_string()],
        )
        .map_err(|reason| format!("agy.exe 官方签名校验未通过：{reason}"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&resolved)
            .map_err(|_| "无法读取 agy 文件权限".to_string())?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err("agy 文件缺少可执行权限".into());
        }
    }
    Ok(resolved)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn candidate_paths(custom: Option<&str>) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Some(custom) = custom.map(str::trim).filter(|value| !value.is_empty()) {
        out.push(("setting", PathBuf::from(custom)));
    }
    if let Some(env_path) = std::env::var("AGY_PATH")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        out.push(("env", PathBuf::from(env_path)));
    }
    let bin_name = if cfg!(windows) { "agy.exe" } else { "agy" };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.as_os_str().is_empty() {
                out.push(("path", dir.join(bin_name)));
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            out.push(("system", local.join("agy").join("bin").join("agy.exe")));
            out.push((
                "system",
                local.join("Programs").join("Antigravity").join("bin").join("agy.exe"),
            ));
            out.push(("system", local.join("magpie-agy-cli").join("agy.exe")));
        }
        if let Some(home) = home_dir() {
            out.push(("system", home.join(".local").join("bin").join("agy.exe")));
            out.push(("system", home.join(".gemini").join("bin").join("agy.exe")));
        }
        for key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
            {
                out.push(("system", base.join("agy").join("agy.exe")));
                out.push(("system", base.join("agy").join("bin").join("agy.exe")));
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = home_dir() {
            out.push(("system", home.join(".local").join("bin").join("agy")));
            out.push(("system", home.join(".gemini").join("bin").join("agy")));
            out.push((
                "system",
                home.join(".local").join("share").join("magpie-agy-cli").join("agy"),
            ));
        }
        out.push(("system", PathBuf::from("/usr/local/bin/agy")));
        out.push(("system", PathBuf::from("/opt/homebrew/bin/agy")));
    }
    out.push(("managed", managed_path()));
    out
}

pub(super) fn discover(custom: Option<&str>) -> Result<AgyBinary, proto::WireError> {
    let custom_trimmed = custom.map(str::trim).filter(|value| !value.is_empty());
    if let Some(explicit) = custom_trimmed {
        let resolved = check_executable(Path::new(explicit)).map_err(|reason| {
            proto::WireError::with_code(
                format!("配置的 Antigravity CLI (agy) 路径不可用：{reason}"),
                "antigravity_cli_invalid",
            )
        })?;
        return Ok(AgyBinary {
            path: resolved,
            source: "setting",
            version: None,
        });
    }
    let mut rejected_reason: Option<String> = None;
    for (source, path) in candidate_paths(None) {
        if !path.exists() {
            continue;
        }
        match check_executable(&path) {
            Ok(resolved) => {
                return Ok(AgyBinary {
                    path: resolved,
                    source,
                    version: None,
                });
            }
            Err(reason) => {
                if rejected_reason.is_none() {
                    rejected_reason = Some(reason);
                }
            }
        }
    }
    let detail = match rejected_reason {
        Some(reason) => format!(
            "检测到本机 agy 但校验未通过（{reason}）。请安装官方 Antigravity CLI（{}）或在「插件 → Antigravity」详情中点击下载安装。",
            install_command_hint()
        ),
        None => format!(
            "未检测到官方 Antigravity CLI (agy)。请执行 {} 安装，或在「插件 → Antigravity」详情中点击下载官方 CLI。",
            install_command_hint()
        ),
    };
    Err(proto::WireError::with_code(detail, "antigravity_cli_missing"))
}

pub(super) async fn probe_version(
    path: &Path,
    cancel: &CancellationToken,
) -> Result<String, proto::WireError> {
    let mut cmd = tokio::process::Command::new(path);
    cmd.arg("--version")
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env_remove("LD_PRELOAD")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("NODE_OPTIONS");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    #[cfg(unix)]
    cmd.process_group(0);

    let child = cmd.spawn().map_err(|_| {
        proto::WireError::with_code("无法启动官方 Antigravity CLI (agy)", "antigravity_cli_missing")
    })?;
    let guard = super::super::super::process_guard::ProcessGuard::new(&child).ok();
    let out = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            if let Some(g) = &guard { g.kill(); }
            return Err(proto::WireError::with_code("Antigravity CLI 检测已取消", "aborted"));
        }
        res = tokio::time::timeout(Duration::from_secs(8), child.wait_with_output()) => {
            match res {
                Ok(Ok(output)) => output,
                Ok(Err(_)) => return Err(proto::WireError::with_code("Antigravity CLI 执行失败", "antigravity_cli_invalid")),
                Err(_) => {
                    if let Some(g) = &guard { g.kill(); }
                    return Err(proto::WireError::with_code("检测 Antigravity CLI 版本超时", "timeout"));
                }
            }
        }
    };
    if !out.status.success() {
        return Err(proto::WireError::with_code(
            "官方 Antigravity CLI 版本检查返回异常状态",
            "antigravity_cli_invalid",
        ));
    }
    let version = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string();
    if version.is_empty() {
        return Err(proto::WireError::with_code(
            "Antigravity CLI 未返回有效版本号",
            "antigravity_cli_invalid",
        ));
    }
    if !version_supported(&version) {
        return Err(proto::WireError::with_code(
            format!(
                "当前 Antigravity CLI 版本（{version}）过低，至少需要 {}.{}.{}，请升级后重试",
                MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2
            ),
            "antigravity_cli_outdated",
        ));
    }
    Ok(version)
}

pub(super) async fn status(
    custom: Option<&str>,
    cancel: &CancellationToken,
) -> Value {
    let install_supported = platform_slug().is_some();
    let installing = INSTALLING.load(Ordering::Acquire);
    match discover(custom) {
        Ok(bin) => match probe_version(&bin.path, cancel).await {
            Ok(version) => json!({
                "available": true,
                "path": bin.path.display().to_string(),
                "source": bin.source,
                "version": version,
                "installSupported": install_supported,
                "installing": installing,
                "installCommand": install_command_hint(),
                "message": "",
            }),
            Err(error) => json!({
                "available": false,
                "path": bin.path.display().to_string(),
                "source": bin.source,
                "version": null,
                "installSupported": install_supported,
                "installing": installing,
                "installCommand": install_command_hint(),
                "message": error.message,
                "code": error.code,
            }),
        },
        Err(error) => json!({
            "available": false,
            "path": null,
            "source": null,
            "version": null,
            "installSupported": install_supported,
            "installing": installing,
            "installCommand": install_command_hint(),
            "message": error.message,
            "code": error.code,
        }),
    }
}

pub(super) async fn install_managed(
    proxy: Option<crate::server::core::proxies::ResolvedProxy>,
    system_proxy_when_unset: bool,
    cancel: CancellationToken,
) -> Result<Value, proto::WireError> {
    let slug = platform_slug().ok_or_else(|| {
        proto::WireError::with_code(
            format!(
                "当前平台（{} / {}）暂不支持自动下载官方 Antigravity CLI",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            "antigravity_cli_unsupported",
        )
    })?;
    if INSTALLING.swap(true, Ordering::AcqRel) {
        return Err(proto::WireError::with_code(
            "官方 Antigravity CLI 正在下载安装中，请稍候",
            "plugin_busy",
        ));
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            INSTALLING.store(false, Ordering::Release);
        }
    }
    let _guard = Guard;

    let client = build_download_client(proxy, system_proxy_when_unset)?;
    let manifest_url = format!("{MANIFEST_BASE}{slug}.json");
    let manifest_bytes = download_bytes(&client, &manifest_url, 256 * 1024, &cancel).await?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(|_| {
        proto::WireError::with_code("官方 Antigravity CLI 发布清单格式无效", "antigravity_cli_install_failed")
    })?;
    let version = manifest["version"].as_str().unwrap_or("").trim().to_string();
    let url = manifest["url"].as_str().unwrap_or("").trim().to_string();
    let expected_sha512 = manifest["sha512"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !url.starts_with("https://")
        || expected_sha512.len() != 128
        || !expected_sha512.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(proto::WireError::with_code(
            "官方 Antigravity CLI 清单缺少有效下载地址或校验摘要",
            "antigravity_cli_install_failed",
        ));
    }

    let dir = managed_dir();
    std::fs::create_dir_all(&dir).map_err(|_| {
        proto::WireError::with_code("无法创建 Antigravity CLI 目录", "antigravity_cli_install_failed")
    })?;
    let tag = random_hex(6);
    let payload_path = dir.join(format!(".download-{tag}"));
    let staged_path = dir.join(format!(
        ".agy-{tag}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ));

    let cleanup = |paths: &[&Path]| {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    };

    let actual_sha512 = match stream_download_to_file(&client, &url, &payload_path, &cancel).await {
        Ok(sum) => sum,
        Err(error) => {
            cleanup(&[&payload_path, &staged_path]);
            return Err(error);
        }
    };
    if actual_sha512 != expected_sha512 {
        cleanup(&[&payload_path, &staged_path]);
        return Err(proto::WireError::with_code(
            "下载的 Antigravity CLI 校验摘要不匹配，已中止安装",
            "antigravity_cli_install_failed",
        ));
    }

    let is_tar_gz = url.split('?').next().unwrap_or("").ends_with(".tar.gz");
    let extract_res = {
        let payload = payload_path.clone();
        let staged = staged_path.clone();
        crate::server::core::blocking::run(move || -> Result<(), String> {
            if is_tar_gz {
                extract_tar_gz_member(&payload, "antigravity", &staged)?;
            } else {
                std::fs::rename(&payload, &staged).map_err(|_| "准备可执行文件失败".to_string())?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
                    .map_err(|_| "设置可执行权限失败".to_string())?;
            }
            check_executable(&staged)?;
            Ok(())
        })
        .await
    };
    if let Err(reason) = extract_res.map_err(|_| "安装过程被中断".to_string()).and_then(|r| r) {
        cleanup(&[&payload_path, &staged_path]);
        return Err(proto::WireError::with_code(
            format!("官方 Antigravity CLI 校验或解包失败：{reason}"),
            "antigravity_cli_install_failed",
        ));
    }

    let verified_version = match probe_version(&staged_path, &cancel).await {
        Ok(v) => v,
        Err(error) => {
            cleanup(&[&payload_path, &staged_path]);
            return Err(error);
        }
    };

    let target = managed_path();
    let backup = dir.join(format!(".old-{tag}.exe"));
    let moved_old = cfg!(windows) && target.exists() && std::fs::rename(&target, &backup).is_ok();
    if let Err(_) = std::fs::rename(&staged_path, &target) {
        if moved_old {
            let _ = std::fs::rename(&backup, &target);
        }
        cleanup(&[&payload_path, &staged_path]);
        return Err(proto::WireError::with_code(
            "替换本机托管的 Antigravity CLI 失败（可能正被占用），请稍后重试",
            "antigravity_cli_install_failed",
        ));
    }
    cleanup(&[&payload_path, &staged_path, &backup]);
    let _ = std::fs::write(
        format!("{}.version", target.display()),
        format!("{}\n", if version.is_empty() { &verified_version } else { &version }),
    );
    Ok(json!({
        "installed": true,
        "path": target.display().to_string(),
        "version": verified_version,
        "source": "managed",
    }))
}

fn build_download_client(
    proxy: Option<crate::server::core::proxies::ResolvedProxy>,
    system_proxy_when_unset: bool,
) -> Result<reqwest::Client, proto::WireError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5));
    if let Some(proxy) = proxy {
        let url = super::profile::proxy_url_string(&proxy).map_err(|reason| {
            proto::WireError::with_code(format!("代理配置无效：{reason}"), "antigravity_cli_install_failed")
        })?;
        let req_proxy = reqwest::Proxy::all(&url).map_err(|_| {
            proto::WireError::with_code("代理地址格式无效", "antigravity_cli_install_failed")
        })?;
        builder = builder.proxy(req_proxy);
    } else if !system_proxy_when_unset {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|_| {
        proto::WireError::with_code("初始化下载客户端失败", "antigravity_cli_install_failed")
    })
}

async fn download_bytes(
    client: &reqwest::Client,
    url: &str,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, proto::WireError> {
    let work = async {
        let mut resp = client.get(url).send().await.map_err(|_| {
            proto::WireError::with_code("无法连接 Antigravity 官方发布服务器", "antigravity_cli_install_failed")
        })?;
        if !resp.status().is_success() {
            return Err(proto::WireError::with_code(
                format!("官方发布服务器返回异常状态（{}）", resp.status().as_u16()),
                "antigravity_cli_install_failed",
            ));
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| {
            proto::WireError::with_code("读取官方发布清单中断", "antigravity_cli_install_failed")
        })? {
            if out.len().saturating_add(chunk.len()) > limit {
                return Err(proto::WireError::with_code("发布清单体积超出限制", "antigravity_cli_install_failed"));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(proto::WireError::with_code("下载已取消", "aborted")),
        res = tokio::time::timeout(Duration::from_secs(30), work) => res.map_err(|_| {
            proto::WireError::with_code("获取官方发布清单超时", "timeout")
        })?,
    }
}

async fn stream_download_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    cancel: &CancellationToken,
) -> Result<String, proto::WireError> {
    let work = async {
        let mut resp = client.get(url).send().await.map_err(|_| {
            proto::WireError::with_code("下载官方 Antigravity CLI 失败", "antigravity_cli_install_failed")
        })?;
        if !resp.status().is_success() {
            return Err(proto::WireError::with_code(
                format!("下载官方 Antigravity CLI 返回异常状态（{}）", resp.status().as_u16()),
                "antigravity_cli_install_failed",
            ));
        }
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dest)
            .map_err(|_| {
                proto::WireError::with_code("无法创建下载临时文件", "antigravity_cli_install_failed")
            })?;
        let mut hasher = Sha512::new();
        let mut total = 0usize;
        while let Some(chunk) = resp.chunk().await.map_err(|_| {
            proto::WireError::with_code("下载官方 Antigravity CLI 网络中断", "antigravity_cli_install_failed")
        })? {
            total = total.saturating_add(chunk.len());
            if total > MAX_DOWNLOAD_BYTES {
                return Err(proto::WireError::with_code(
                    "下载的 Antigravity CLI 体积超出上限",
                    "antigravity_cli_install_failed",
                ));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).map_err(|_| {
                proto::WireError::with_code("写入下载文件失败", "antigravity_cli_install_failed")
            })?;
        }
        file.sync_all().map_err(|_| {
            proto::WireError::with_code("落盘下载文件失败", "antigravity_cli_install_failed")
        })?;
        Ok(format!("{:x}", hasher.finalize()))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(proto::WireError::with_code("下载已取消", "aborted")),
        res = tokio::time::timeout(Duration::from_secs(600), work) => res.map_err(|_| {
            proto::WireError::with_code("下载官方 Antigravity CLI 超时", "timeout")
        })?,
    }
}

fn extract_tar_gz_member(archive_path: &Path, member: &str, dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive_path).map_err(|_| "打开压缩包失败".to_string())?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    for entry in tar.entries().map_err(|_| "压缩包格式无效".to_string())?.take(1024) {
        let mut entry = entry.map_err(|_| "读取压缩包条目失败".to_string())?;
        let name = entry
            .path()
            .map_err(|_| "读取压缩包文件名失败".to_string())?
            .to_string_lossy()
            .trim_start_matches("./")
            .to_string();
        if name == member && entry.header().entry_type().is_file() {
            if entry.size() > MAX_DOWNLOAD_BYTES as u64 {
                return Err("压缩包内的可执行文件超出大小限制".into());
            }
            let mut out = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(dest)
                .map_err(|_| "创建目标文件失败".to_string())?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = entry.read(&mut buf).map_err(|_| "解包失败".to_string())?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(|_| "写入解包文件失败".to_string())?;
            }
            out.sync_all().map_err(|_| "同步解包文件失败".to_string())?;
            return Ok(());
        }
    }
    Err(format!("压缩包中未找到 {member} 可执行文件"))
}

pub(super) fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    let _ = getrandom::getrandom(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_checks_min_version() {
        assert_eq!(parse_version("1.5.23\n"), Some((1, 5, 23)));
        assert_eq!(parse_version("v1.4.12-beta.1"), Some((1, 4, 12)));
        assert!(version_supported("1.4.12"));
        assert!(version_supported("1.5.23"));
        assert!(!version_supported("1.4.11"));
        assert!(!version_supported("0.9.0"));
    }
}
