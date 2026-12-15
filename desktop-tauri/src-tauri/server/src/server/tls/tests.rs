use super::*;
use axum::{
    extract::ConnectInfo, http::header::SET_COOKIE, routing::get, serve::ListenerExt, Router,
};
use tokio::io::AsyncWriteExt;

// 仅用于回环测试的自签名证书和配套测试密钥。
const CERT: &[u8] = include_bytes!("localhost-cert.pem");
const KEY: &[u8] = include_bytes!("localhost-test-key.pem");

fn fixture(interval: Duration) -> (tempfile::TempDir, Acceptor) {
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    std::fs::write(&cert, CERT).unwrap();
    std::fs::write(&key, KEY).unwrap();
    let rx = configure(Some(cert), Some(key), interval).unwrap().unwrap();
    (dir, rx)
}

#[test]
fn http_by_default_but_incomplete_or_invalid_tls_fails_startup() {
    assert!(configure(None, None, RELOAD_INTERVAL).unwrap().is_none());
    let missing = Some(PathBuf::from("missing.pem"));
    assert!(configure(missing.clone(), None, RELOAD_INTERVAL).is_err());
    assert!(configure(None, missing.clone(), RELOAD_INTERVAL).is_err());
    assert!(configure(missing.clone(), missing, RELOAD_INTERVAL).is_err());
    let invalid = PemPair {
        chain: CERT.to_vec(),
        key: CERT.to_vec(),
    };
    assert!(invalid.acceptor().is_err());
}

#[tokio::test]
async fn reload_retries_incomplete_pair_and_updates_both_ports() {
    let (dir, mut gateway) = fixture(Duration::from_millis(20));
    let mut panel = gateway.clone();
    let old = gateway.borrow().config().clone();
    let key = dir.path().join("key.pem");
    std::fs::write(&key, b"incomplete").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), gateway.changed())
            .await
            .is_err()
    );
    assert!(Arc::ptr_eq(&old, panel.borrow().config()));
    // PEM 末尾加空行模拟新文件。相同内容不应反复重建会话配置。
    let mut renewed = KEY.to_vec();
    renewed.push(b'\n');
    std::fs::write(&key, renewed).unwrap();
    tokio::time::timeout(Duration::from_secs(3), gateway.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(panel.has_changed().unwrap());
    let current = panel.borrow_and_update().config().clone();
    assert!(!Arc::ptr_eq(&old, &current));
    assert!(Arc::ptr_eq(&current, gateway.borrow().config()));
    assert!(
        tokio::time::timeout(Duration::from_millis(80), panel.changed())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn stalled_handshake_does_not_block_https_or_shutdown() {
    let (_dir, rx) = fixture(RELOAD_INTERVAL);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let listener = TlsListener::new(socket, rx).tap_io(|_: &mut TlsStream<TcpStream>| {});
    async fn login(
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        headers: axum::http::HeaderMap,
    ) -> impl axum::response::IntoResponse {
        assert_eq!(headers["x-forwarded-proto"], "https");
        assert!(peer.ip().is_loopback());
        axum::response::AppendHeaders([
            (SET_COOKIE, "test=value; HttpOnly"),
            (SET_COOKIE, "id=1; secure"),
        ])
    }
    let router = Router::new()
        .route("/", get(login))
        .layer(axum::middleware::from_fn(https_context));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let _silent = TcpStream::connect(address).await.unwrap();
    let mut malformed = TcpStream::connect(address).await.unwrap();
    malformed
        .write_all(b"GET / HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    malformed.shutdown().await.unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_pem(CERT).unwrap())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let response = client
        .get(format!("https://{address}/"))
        .header("x-forwarded-proto", "http")
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let cookies: Vec<_> = response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(cookies, ["test=value; HttpOnly; Secure", "id=1; secure"]);
    drop(response);
    drop(client);
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}
