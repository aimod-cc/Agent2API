use crate::server::core::update::UpdateError;

pub(super) const ISOLATED_USER: &str = "agent2api";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PasswdEntry<'a> {
    pub uid: u32,
    pub home: &'a str,
    pub shell: &'a str,
}

pub(super) fn valid_username(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(super) fn is_non_login_shell(shell: &str) -> bool {
    matches!(shell.trim().rsplit('/').next(), None | Some("") | Some("nologin") | Some("false"))
}

pub(super) fn resolve_expected_user(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| ISOLATED_USER.to_string())
}

pub(super) fn passwd_entry_for_user<'a>(passwd: &'a str, username: &str) -> Option<PasswdEntry<'a>> {
    for line in passwd.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let Some(name) = fields.next() else { continue };
        if name != username {
            continue;
        }
        let _password = fields.next();
        let Some(uid_text) = fields.next() else { continue };
        let Ok(uid) = uid_text.parse::<u32>() else { continue };
        let _gid = fields.next();
        let _gecos = fields.next();
        let Some(home) = fields.next() else { continue };
        let Some(shell) = fields.next() else { continue };
        return Some(PasswdEntry { uid, home, shell });
    }
    None
}

/// 核验连接本机升级通道的对端身份与受管服务账号是否一致。
///
/// - 隔离模式（默认 `agent2api`）：要求非 root UID 且与 `/etc/passwd` 一致；旧版未配置
///   `AGENT2API_UPDATER_USER` 时自动回落为 `agent2api`，保持拒绝 `uid == 0`。
/// - 个人用户模式（显式配置为登录用户，含 `root`）：要求对端 UID 与该用户真实 UID 一致，
///   且账号具备可登录 shell 与有效个人主目录，防止误指非受管系统账号。
pub(super) fn validate_peer_and_identity(
    expected_user: &str,
    service_uid: u32,
    peer_uid: u32,
    passwd: &str,
) -> Result<(), UpdateError> {
    if !valid_username(expected_user) {
        return Err(UpdateError::new("升级组件服务账号配置无效"));
    }
    let root_user = expected_user == "root";
    if root_user {
        if service_uid != 0 {
            return Err(UpdateError::new("升级组件服务账号配置无效"));
        }
    } else if service_uid == 0 {
        return Err(UpdateError::new("无权访问本机升级入口"));
    }
    if peer_uid != service_uid {
        return Err(UpdateError::new("无权访问本机升级入口"));
    }
    let entry = passwd_entry_for_user(passwd, expected_user)
        .ok_or_else(|| UpdateError::new("升级组件配置的服务账号不存在"))?;
    if entry.uid != service_uid {
        return Err(UpdateError::new("升级组件服务账号与系统 UID 不一致"));
    }
    if expected_user != ISOLATED_USER
        && (is_non_login_shell(entry.shell) || !entry.home.starts_with('/') || entry.home == "/")
    {
        return Err(UpdateError::new("个人用户模式的服务账号不是有效的登录用户"));
    }
    Ok(())
}

pub(super) fn systemd_user_matches(actual_user: &str, expected_user: &str) -> bool {
    let actual = actual_user.trim();
    if expected_user == "root" {
        actual == "root" || actual.is_empty()
    } else {
        actual == expected_user
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PASSWD: &str = "\
# comment
root:x:0:0:root:/root:/bin/bash
agent2api:x:999:987::/home/agent2api:/usr/sbin/nologin
nobody:x:65534:65534:nobody:/nonexistent:/bin/false
ubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash
broken:x:1001:1001:Broken:/:/bin/bash
";

    #[test]
    fn defaults_missing_updater_user_to_isolated_account() {
        assert_eq!(resolve_expected_user(None), "agent2api");
        assert_eq!(resolve_expected_user(Some("  ")), "agent2api");
        assert_eq!(resolve_expected_user(Some(" ubuntu ")), "ubuntu");
    }

    #[test]
    fn accepts_isolated_personal_and_root_managed_identities() {
        assert!(validate_peer_and_identity("agent2api", 999, 999, SAMPLE_PASSWD).is_ok());
        assert!(validate_peer_and_identity("ubuntu", 1000, 1000, SAMPLE_PASSWD).is_ok());
        assert!(validate_peer_and_identity("root", 0, 0, SAMPLE_PASSWD).is_ok());
    }

    #[test]
    fn rejects_mismatched_spoofed_or_non_login_identities() {
        // Legacy isolated mode must still reject uid 0
        assert!(validate_peer_and_identity("agent2api", 0, 0, SAMPLE_PASSWD).is_err());
        // Peer UID mismatch
        assert!(validate_peer_and_identity("ubuntu", 1000, 1001, SAMPLE_PASSWD).is_err());
        assert!(validate_peer_and_identity("root", 0, 1000, SAMPLE_PASSWD).is_err());
        // Passwd UID mismatch
        assert!(validate_peer_and_identity("ubuntu", 1001, 1001, SAMPLE_PASSWD).is_err());
        // Non-login shell cannot be used as personal user mode
        assert!(validate_peer_and_identity("nobody", 65534, 65534, SAMPLE_PASSWD).is_err());
        // Invalid home directory '/'
        assert!(validate_peer_and_identity("broken", 1001, 1001, SAMPLE_PASSWD).is_err());
        // Invalid username characters
        assert!(validate_peer_and_identity("bad user", 1000, 1000, SAMPLE_PASSWD).is_err());
    }

    #[test]
    fn matches_systemd_service_user_property() {
        assert!(systemd_user_matches("agent2api\n", "agent2api"));
        assert!(systemd_user_matches("ubuntu", "ubuntu"));
        assert!(systemd_user_matches("root", "root"));
        assert!(systemd_user_matches("", "root"));
        assert!(!systemd_user_matches("ubuntu", "agent2api"));
        assert!(!systemd_user_matches("agent2api", "ubuntu"));
        assert!(!systemd_user_matches("", "ubuntu"));
    }
}
