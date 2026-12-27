//! 独立服务端可选的 HTTPS 监听。网关与面板共享证书，换证不打断已有连接。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::serve::Listener;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HANDSHAKES: usize = 128;

/// 标记当前请求经由进程原生 TLS 监听进入（不可被客户端请求头伪造）。
#[derive(Clone, Copy, Debug)]
pub struct NativeTlsConnection;

pub(super) async fn https_context(
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // 面板登录、工具地址和图片链接都用此头判断协议，以实际连接为准；同时写入
    // 不可伪造的扩展标记，供 trusted_proxies 优先判定原生 HTTPS。
    request.extensions_mut().insert(NativeTlsConnection);
    request.headers_mut().insert(
        "x-forwarded-proto",
        axum::http::HeaderValue::from_static("https"),
    );
    let mut response = next.run(request).await;
    // 登录时可能同时下发多枚 Cookie，保留原有属性和敏感标记。
    for (name, value) in response.headers_mut().iter_mut() {
        if name != axum::http::header::SET_COOKIE {
            continue;
        }
        let cookie = value.as_bytes();
        if cookie
            .split(|b| *b == b';')
            .skip(1)
            .any(|attr| attr.trim_ascii().eq_ignore_ascii_case(b"secure"))
        {
            continue;
        }
        let mut bytes = cookie.to_vec();
        bytes.extend_from_slice(b"; Secure");
        if let Ok(mut secure) = axum::http::HeaderValue::from_bytes(&bytes) {
            secure.set_sensitive(value.is_sensitive());
            *value = secure;
        }
    }
    response
}

const RELOAD_INTERVAL: Duration = Duration::from_secs(30);
pub(super) type Acceptor = watch::Receiver<TlsAcceptor>;

pub(super) fn from_env() -> Result<Option<Acceptor>, String> {
    let path = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    configure(
        path("AGENT2API_TLS_CERT"),
        path("AGENT2API_TLS_KEY"),
        RELOAD_INTERVAL,
    )
}

fn configure(
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    interval: Duration,
) -> Result<Option<Acceptor>, String> {
    let (cert, key) = match (cert, key) {
        (None, None) => return Ok(None),
        (Some(cert), Some(key)) => (cert, key),
        _ => return Err("AGENT2API_TLS_CERT 和 AGENT2API_TLS_KEY 必须同时设置".into()),
    };
    let initial = PemPair::read(&cert, &key)?;
    let mut fingerprint = initial.fingerprint();
    let (tx, rx) = watch::channel(initial.acceptor()?);
    #[cfg(unix)]
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .map_err(|error| format!("注册 TLS 换证信号失败: {error}"))?;

    // 两个端口只读一份文件。所有监听退出后不再轮询，也不持有旧私钥。
    crate::spawn_task(async move {
        loop {
            #[cfg(unix)]
            let refresh = async {
                tokio::select! {
                    _ = tokio::time::sleep(interval) => (),
                    Some(()) = hangup.recv() => (),
                }
            };
            #[cfg(not(unix))]
            let refresh = tokio::time::sleep(interval);
            tokio::select! {
                _ = tx.closed() => return,
                _ = refresh => {}
            }
            let paths = (cert.clone(), key.clone());
            let update = tokio::task::spawn_blocking(move || {
                PemPair::read(&paths.0, &paths.1)?.changed(fingerprint)
            })
            .await;
            match update {
                Ok(Ok(None)) => {}
                Ok(Ok(Some((next, acceptor)))) => {
                    if tx.send(acceptor).is_err() {
                        return;
                    }
                    fingerprint = next;
                    super::logging::log("[TLS]", "已更新证书，现有连接不受影响");
                }
                Ok(Err(error)) => {
                    super::logging::log("[TLS]", &format!("换证失败，继续使用原证书: {error}"))
                }
                Err(error) => super::logging::log("[TLS]", &format!("读取证书任务异常: {error}")),
            }
        }
    });
    Ok(Some(rx))
}

struct PemPair {
    chain: Vec<u8>,
    key: Vec<u8>,
}

impl PemPair {
    fn read(cert: &Path, key: &Path) -> Result<Self, String> {
        let read = |path: &Path| {
            std::fs::read(path)
                .map_err(|error| format!("读取 TLS 文件 {} 失败: {error}", path.display()))
        };
        Ok(Self {
            chain: read(cert)?,
            key: read(key)?,
        })
    }

    // 对实际解析的内容做比较，避免文件被等长替换、时间戳未变时漏掉更新。
    fn fingerprint(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(self.chain.len().to_le_bytes())
            .chain_update(&self.chain)
            .chain_update(&self.key)
            .finalize()
            .into()
    }

    fn changed(self, active: [u8; 32]) -> Result<Option<([u8; 32], TlsAcceptor)>, String> {
        let next = self.fingerprint();
        if active == next {
            return Ok(None);
        }
        // 续签工具可能分两步替换文件。证书与私钥匹配后才发布新配置。
        Ok(Some((next, self.acceptor()?)))
    }

    fn acceptor(self) -> Result<TlsAcceptor, String> {
        let certificates = CertificateDer::pem_slice_iter(&self.chain)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("TLS 证书链解析失败: {error}"))?;
        let private_key = PrivateKeyDer::from_pem_slice(&self.key)
            .map_err(|error| format!("TLS 私钥解析失败: {error}"))?;
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("TLS 协议配置失败: {error}"))?
            .with_no_client_auth()
            .with_single_cert(certificates, private_key)
            .map_err(|error| format!("TLS 证书或私钥无效: {error}"))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

type Handshake = Option<(TlsStream<TcpStream>, SocketAddr)>;

pub(super) struct TlsListener<L> {
    inner: L,
    acceptor: Acceptor,
    handshakes: JoinSet<Handshake>,
}

impl<L> TlsListener<L> {
    pub(super) fn new(inner: L, acceptor: Acceptor) -> Self {
        Self {
            inner,
            acceptor,
            handshakes: JoinSet::new(),
        }
    }
}

impl<L> Listener for TlsListener<L>
where
    L: Listener<Io = TcpStream, Addr = SocketAddr>,
{
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                completed = self.handshakes.join_next(), if !self.handshakes.is_empty() => {
                    if let Some(Ok(Some(connection))) = completed {
                        return connection;
                    }
                }
                (socket, address) = self.inner.accept(), if self.handshakes.len() < MAX_HANDSHAKES => {
                    let acceptor = self.acceptor.borrow().clone();
                    // 慢客户端不阻塞其他握手，半开连接受并发数和超时双重限制。
                    self.handshakes.spawn(async move {
                        match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(socket)).await {
                            Ok(Ok(stream)) => Some((stream, address)),
                            _ => None,
                        }
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

#[cfg(test)]
mod tests;
