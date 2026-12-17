use axum::http::HeaderMap;
use tokio_util::sync::CancellationToken;

use super::local_session;

#[derive(Clone)]
pub(crate) enum Source {
    Local(local_session::Source),
    Panel { digest: String, session: String, expires_at: i64, revoked: CancellationToken },
}

impl Source {
    pub(crate) fn capture(headers: &HeaderMap) -> Option<Self> {
        let candidates = super::access_candidates(headers);
        for token in &candidates {
            if let Some(source) = local_session::capture(token) { return Some(Self::Local(source)); }
        }
        // 面板并发请求与会话持久化也会短暂持有 access_tokens 锁；这里阻塞等待而非 try_lock，
        // 避免瞬时锁竞争被误判为「面板会话不存在或已失效」。
        let table = super::access_tokens().lock().ok()?;
        for token in candidates {
            let digest = super::sha256_hex(&token);
            if let Some((session, expires_at)) = table.get(&digest).filter(|(_, at)| *at > super::now_ms()) {
                return Some(Self::Panel { digest, session: session.clone(), expires_at: *expires_at, revoked: CancellationToken::new() });
            }
        }
        None
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => a.same(b),
            (Self::Panel { digest: a, session: sa, expires_at: ea, .. }, Self::Panel { digest: b, session: sb, expires_at: eb, .. }) => a == b && sa == sb && ea == eb,
            _ => false,
        }
    }

    pub(crate) fn revocation(&self) -> CancellationToken {
        match self { Self::Local(source) => source.revocation(), Self::Panel { revoked, .. } => revoked.clone() }
    }

    pub(crate) fn refresh_revocation(&self) {
        let Self::Panel { digest, session, expires_at, revoked } = self else { return; };
        match super::access_tokens().try_lock() {
            Ok(table) => {
                if *expires_at <= super::now_ms() || table.get(digest).is_none_or(|(id, at)| id != session || at != expires_at) {
                    revoked.cancel();
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {},
            Err(std::sync::TryLockError::Poisoned(_)) => revoked.cancel(),
        }
    }

    pub(crate) fn is_current(&self) -> bool { self.with_current(|| ()).is_some() }

    pub(crate) fn with_current<R>(&self, action: impl FnOnce() -> R) -> Option<R> {
        match self {
            Self::Local(source) => source.with_current(action),
            Self::Panel { digest, session, expires_at, revoked } => {
                if revoked.is_cancelled() { return None; }
                // 托管登录轮询与前端 HTTP 鉴权会并发访问 access_tokens；阻塞取锁可避免
                // 瞬时 WouldBlock 被误判成会话撤销导致登录中途报错（#940）。
                let table = super::access_tokens().lock().ok()?;
                if *expires_at <= super::now_ms() || table.get(digest).is_none_or(|(id, at)| id != session || at != expires_at) {
                    revoked.cancel();
                    return None;
                }
                Some(action())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn panel_source_waits_for_transient_access_tokens_lock() {
        let token = format!("test-panel-token-{}", super::super::now_ms());
        let digest = super::super::sha256_hex(&token);
        let session = "sess-1".to_string();
        let expires_at = super::super::now_ms() + 60_000;
        {
            let mut table = super::super::access_tokens().lock().unwrap();
            table.insert(digest.clone(), (session.clone(), expires_at));
        }
        let source = Source::Panel {
            digest: digest.clone(),
            session,
            expires_at,
            revoked: CancellationToken::new(),
        };

        let guard = super::super::access_tokens().lock().unwrap();
        let cloned = source.clone();
        let handle = std::thread::spawn(move || cloned.is_current());
        std::thread::sleep(Duration::from_millis(20));
        drop(guard);

        assert!(handle.join().unwrap());
        super::super::access_tokens().lock().unwrap().remove(&digest);
    }
}
