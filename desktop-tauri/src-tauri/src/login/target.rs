//! 登录桥的网关目标抽象：本机走内嵌网关，客户端远端模式走当前绑定的远端服务器。
//!
//! 职责边界：
//! - 桌面壳只负责窗口、导航白名单、回调/Cookie 捕获与轮询；插件全部运行在目标网关侧。
//! - 远端模式下不等待本机网关启动、不查本机插件目录，并按远端会话代次隔离托管流程。

use serde_json::Value;

use crate::state::ActiveLogin;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LoginTarget {
    Local,
    Remote { connection: String },
}

impl LoginTarget {
    pub(crate) fn current(connection: Option<&str>) -> Result<Self, String> {
        if crate::remote::remote() {
            let conn = connection
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "缺少服务器标识，请重新打开页面".to_string())?;
            crate::remote::ready_target(Some(conn))?;
            Ok(Self::Remote {
                connection: conn.to_string(),
            })
        } else {
            Ok(Self::Local)
        }
    }

    pub(crate) fn from_active(active: &ActiveLogin) -> Self {
        match active.connection.as_deref().filter(|value| !value.is_empty()) {
            Some(connection) => Self::Remote {
                connection: connection.to_string(),
            },
            None => Self::Local,
        }
    }

    pub(crate) fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    pub(crate) fn connection(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote { connection } => Some(connection.as_str()),
        }
    }

    pub(crate) fn matches_active(&self, active: &ActiveLogin) -> bool {
        match self {
            Self::Local => active.connection.is_none(),
            Self::Remote { connection } => active.connection.as_deref() == Some(connection.as_str()),
        }
    }

    pub(crate) async fn wait_ready(&self) -> Result<(), String> {
        match self {
            Self::Local => crate::startup::wait().await,
            Self::Remote { connection } => {
                crate::remote::ready_target(Some(connection)).map(|_| ())
            }
        }
    }

    /// 发起登录前刷新临期远端访问令牌，避免在托管流程中途被动换 token 导致来源失配。
    pub(crate) async fn prepare_session(&self) -> Result<(), String> {
        match self {
            Self::Local => crate::panel_session::ensure_local_access(),
            Self::Remote { connection } => crate::remote::ensure_session(Some(connection)).await,
        }
    }

    pub(crate) fn session_revision(&self) -> u64 {
        match self {
            Self::Local => crate::panel_session::revision(),
            Self::Remote { .. } => crate::remote::session_revision(),
        }
    }

    pub(crate) fn check_session(&self, expected_revision: u64) -> bool {
        match self {
            Self::Local => crate::panel_session::revision() == expected_revision,
            Self::Remote { connection } => {
                crate::remote::session_revision() == expected_revision
                    && crate::remote::check_connection(Some(connection)).is_ok()
            }
        }
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        match self {
            Self::Local => crate::gateway::call(method, path, body).await,
            Self::Remote { connection } => {
                crate::remote::request(Some(connection), method, path, body, None, false).await
            }
        }
    }

    pub(crate) async fn call_without_auth_replay(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        match self {
            Self::Local => crate::gateway::call_without_auth_replay(method, path, body).await,
            Self::Remote { connection } => {
                crate::remote::request_without_auth_replay(
                    Some(connection),
                    method,
                    path,
                    body,
                    60,
                )
                .await
            }
        }
    }

    pub(crate) async fn call_without_auth_replay_with_timeout(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        match self {
            Self::Local => crate::gateway::call_with_timeout(method, path, body, timeout_ms).await,
            Self::Remote { connection } => {
                let secs = timeout_ms.div_ceil(1000).max(1);
                crate::remote::request_without_auth_replay(
                    Some(connection),
                    method,
                    path,
                    body,
                    secs,
                )
                .await
            }
        }
    }

    pub(crate) fn raccoon_callback_origin(&self) -> Result<String, String> {
        match self {
            Self::Local => Ok(format!("http://127.0.0.1:{}", crate::gateway::proxy_port())),
            Self::Remote { connection } => {
                let base = crate::remote::base_url(Some(connection))?;
                raccoon_loopback_origin(&base)
            }
        }
    }
}

pub(crate) fn raccoon_loopback_origin(base: &str) -> Result<String, String> {
    let url = url::Url::parse(base).map_err(|_| "远端服务器地址无效".to_string())?;
    let loopback = matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]")
    );
    if url.scheme() == "http" && loopback && url.port().is_some_and(|port| port > 0) {
        Ok(url.origin().ascii_serialization())
    } else {
        Err(
            "小浣熊系统浏览器登录只接受 http://127.0.0.1 或 localhost 带端口的回环地址；连接远程服务器时请改用「内置窗口」登录。"
                .into(),
        )
    }
}

pub(crate) fn is_session_lost_error(message: &str) -> bool {
    matches!(
        message,
        "需要登录远端服务器" | "远端登录已过期，请重新登录" | "服务器已切换，请重新操作"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raccoon_origin_accepts_loopback_http_with_explicit_port_only() {
        assert_eq!(
            raccoon_loopback_origin("http://127.0.0.1:13065").unwrap(),
            "http://127.0.0.1:13065"
        );
        assert_eq!(
            raccoon_loopback_origin("http://localhost:3065").unwrap(),
            "http://localhost:3065"
        );
        assert!(raccoon_loopback_origin("https://gw.example.com").is_err());
        assert!(raccoon_loopback_origin("http://192.168.1.10:3065").is_err());
        assert!(raccoon_loopback_origin("http://127.0.0.1").is_err());
    }

    #[test]
    fn session_lost_errors_are_detected_distinct_from_task_expiry() {
        assert!(is_session_lost_error("远端登录已过期，请重新登录"));
        assert!(is_session_lost_error("需要登录远端服务器"));
        assert!(is_session_lost_error("服务器已切换，请重新操作"));
        assert!(!is_session_lost_error("登录任务不存在或已过期"));
    }
}
