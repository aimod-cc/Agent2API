use std::fs::File;
use std::path::Path;

pub struct ClientLock { _files: Vec<File> }

fn normalize_key(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().to_ascii_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

pub fn client_lock(executable: &Path, targets: &std::collections::BTreeMap<String, super::storage::Target>) -> Result<ClientLock, String> {
    use sha2::{Digest, Sha256};
    let executable = super::paths::checked(executable, false)?;
    let mut keys = vec![format!("exe:{}", normalize_key(&executable))];
    for target in targets.values() {
        keys.push(match target {
            super::storage::Target::JsonFile { path, .. }
            | super::storage::Target::Sqlite { path, .. }
            | super::storage::Target::PresenceFile { path } => {
                format!("file:{}", normalize_key(&super::paths::checked(path, true)?))
            }
            super::storage::Target::Keyring { target, .. } => format!("keyring:{}", target.to_ascii_lowercase()),
        });
    }
    let mut keys: Vec<_> = keys.iter().map(|key| format!("{:x}", Sha256::digest(key.as_bytes()))).collect();
    keys.sort(); keys.dedup();
    acquire_lock_keys(&keys)
}

pub fn isolated_lock(profile_root: &Path) -> Result<ClientLock, String> {
    use sha2::{Digest, Sha256};
    let root = super::paths::checked(profile_root, true)?;
    let key = format!("{:x}", Sha256::digest(format!("isolated:{}", normalize_key(&root)).as_bytes()));
    acquire_lock_keys(&[key])
}

fn acquire_lock_keys(keys: &[String]) -> Result<ClientLock, String> {
    #[cfg(windows)]
    let directory = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
        .ok_or("当前用户的客户端占位目录不可用")?.join("Agent2API/desktop-client-locks");
    #[cfg(not(windows))]
    let directory = crate::paths::config_dir().join("desktop-client-locks");
    super::paths::checked(&directory, true)?;
    std::fs::create_dir_all(&directory).map_err(|_| "客户端切换占位目录不可用")?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut files = Vec::new();
        for key in keys {
            let path = directory.join(format!("{key}.lock"));
            super::paths::checked(&path, true)?;
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0)
                .open(path).map_err(|_| "该客户端已有切换操作，请等待完成")?;
            files.push(file);
        }
        Ok(ClientLock { _files: files })
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::os::unix::io::AsRawFd;
        let _ = std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700));
        let mut files = Vec::new();
        for key in keys {
            let path = directory.join(format!("{key}.lock"));
            super::paths::checked(&path, true)?;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)
                .map_err(|_| "该客户端切换占位文件不可打开")?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Err("该客户端已有切换操作，请等待完成".into());
            }
            files.push(file);
        }
        Ok(ClientLock { _files: files })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = keys;
        Err("当前平台尚未接通本机客户端启动".into())
    }
}
