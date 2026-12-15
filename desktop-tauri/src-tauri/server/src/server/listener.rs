//! 同步取得全部端口后才启动监听；来源地址与原路由保持不变。
//! 正常serve返回才确认在途连接退出，异常析构不能冒充HTTP排空。

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{serve::ListenerExt, Router};

use crate::port_conflict::{ConflictKind, PortConflict};

use super::shutdown::{Role, Shared, TaskGuard};
use super::tls::{self, TlsListener};
use super::{http, logging, ServerState};

/// accept 因资源不足失败后，等多久再试一次。
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
/// 资源不足的日志最多多久一行：未认证连接就能把它触发出来，不限频等于开了个刷日志的口子。
const SHORTAGE_LOG_INTERVAL: Duration = Duration::from_secs(10);

pub(super) struct Bound {
    pub(super) role: Role,
    socket: TcpListener,
    router: Router,
    tls: Option<tls::Acceptor>,
}

pub(super) fn bind(state: &ServerState) -> Result<Vec<Bound>, PortConflict> {
    // 桌面壳依赖本机 HTTP。仅独立服务端读取证书，配置错误时不能降级为明文。
    let tls = if state.local_panel {
        None
    } else {
        tls::from_env().map_err(|error| {
            PortConflict::new(ConflictKind::Other, state.port, None, &error)
        })?
    };
    let panel_port = state.panel_port.filter(|port| *port != state.port);
    let main_router = if panel_port.is_some() {
        http::gateway_router(state.clone())
    } else {
        http::router(state.clone())
    };
    let panel_router = panel_port.map(|port| (port, http::panel_router(state.clone())));
    let main = bind_socket(SocketAddr::new(state.host, state.port))?;
    let mut listeners = vec![Bound {
        role: Role::Main,
        socket: main,
        router: main_router,
        tls: tls.clone(),
    }];
    if let Some((port, router)) = panel_router {
        // 第二端口失败时main随本地变量释放，尚未spawn任何serve或关闭任务。
        let socket = bind_socket(SocketAddr::new(state.host, port))?;
        listeners.push(Bound {
            role: Role::Panel,
            socket,
            router,
            tls,
        });
    }
    Ok(listeners)
}

fn bind_socket(addr: SocketAddr) -> Result<TcpListener, PortConflict> {
    let socket = TcpListener::bind(addr)
        .map_err(|error| PortConflict::from_bind_error(addr.port(), &error, None))?;
    socket.set_nonblocking(true).map_err(|error| {
        PortConflict::new(
            ConflictKind::Other,
            addr.port(),
            None,
            &format!("设置监听为非阻塞失败: {error}"),
        )
    })?;
    Ok(socket)
}

/// accept 失败后的处置。
#[derive(Debug)]
enum AcceptFailure {
    /// 单条连接的抖动：让出一次调度后立刻重试。
    Retry,
    /// 进程资源暂时不够（fd、缓冲区、内存）：等一段时间再试，不算监听失败。
    Backoff(Duration),
    /// 监听本身已经不可用：登记错误并请求关停。
    Fatal,
}

/// accept 失败是不是「进程资源暂时不够」：fd（单个进程或整个系统）、缓冲区、内存。
///
/// 按原始错误码判断：std 没有稳定的 ErrorKind 能区分它们（`TooManyOpenFiles` 尚未稳定，
/// ENOBUFS 归在 Uncategorized）。内存不足各平台都映射成 `OutOfMemory`，走 ErrorKind 即可。
fn is_resource_shortage(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::OutOfMemory {
        return true;
    }
    #[cfg(unix)]
    {
        matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS))
    }
    #[cfg(windows)]
    {
        // WSAEMFILE / WSAENOBUFS：本 crate 没有链 WinSock 绑定，按数值写。
        matches!(error.raw_os_error(), Some(10024 | 10055))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// 判定一次 accept 失败属于哪一类。
fn accept_failure(error: &std::io::Error) -> AcceptFailure {
    if matches!(error.kind(), std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::Interrupted)
    {
        AcceptFailure::Retry
    } else if is_resource_shortage(error) {
        // fd 或缓冲区暂时不够不是监听失败：资源一放开，同一个监听套接字照样能接。
        AcceptFailure::Backoff(ACCEPT_BACKOFF)
    } else {
        AcceptFailure::Fatal
    }
}

/// accept 循环里「出错后怎么办」的状态。
#[derive(Default)]
struct AcceptRecovery {
    /// 上一行资源不足日志的时刻。
    logged_at: Option<Instant>,
}

impl AcceptRecovery {
    /// 处理一次 accept 失败。返回 false 表示此后不再接受连接：监听已经失败
    /// （已登记错误并请求关停），或等待期间收到了停止请求。
    async fn absorb(&mut self, shared: &Shared, role: Role, error: &std::io::Error) -> bool {
        match accept_failure(error) {
            AcceptFailure::Retry => {
                // 与原框架相同：单条连接抖动不是整个监听失败，下一轮仍优先查停止。
                tokio::task::yield_now().await;
            }
            AcceptFailure::Backoff(delay) => {
                // 资源不足期间按时报一次现状：逐次都记会被未认证连接刷屏，
                // 一直不好转时则靠这一行看得出还没恢复。
                if self.claim_shortage_log(Instant::now()) {
                    logging::log(
                        "[Server]",
                        &format!(
                            "⚠️  {}暂时无法接收新连接（{error}）：进程可用的 fd、缓冲区或内存不足，{} 毫秒后重试直到恢复；已建立的连接不受这段等待影响",
                            role.label(),
                            ACCEPT_BACKOFF.as_millis()
                        ),
                    );
                }
                // 等待不能盖过停止请求：否则这段时间里的关停会被拖到等待结束。
                tokio::select! {
                    biased;
                    _ = shared.requested() => return false,
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            AcceptFailure::Fatal => {
                shared.listener_failed(role, format!("{}接收连接失败: {error}", role.label()));
                return false;
            }
        }
        true
    }

    /// 申请记一行资源不足日志：相邻两行至少隔 SHORTAGE_LOG_INTERVAL，没到间隔返回 false。
    fn claim_shortage_log(&mut self, now: Instant) -> bool {
        let due = self
            .logged_at
            .is_none_or(|at| now.duration_since(at) >= SHORTAGE_LOG_INTERVAL);
        if due {
            self.logged_at = Some(now);
        }
        due
    }
}

struct ObservedListener {
    socket: tokio::net::TcpListener,
    shared: Arc<Shared>,
    role: Role,
    recovery: AcceptRecovery,
}

impl axum::serve::Listener for ObservedListener {
    type Io = tokio::net::TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                biased;
                _ = self.shared.requested() => {
                    // Listener契约没有EOF；外层graceful信号会停止accept并等待已登记连接。
                    return std::future::pending().await;
                }
                result = self.socket.accept() => match result {
                    Ok((socket, address)) => {
                        if self.shared.stopping() {
                            drop(socket);
                            return std::future::pending().await;
                        }
                        return (socket, address);
                    }
                    Err(error) => {
                        if !self.recovery.absorb(&self.shared, self.role, &error).await {
                            return std::future::pending().await;
                        }
                    }
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.socket.local_addr()
    }
}

pub(super) async fn serve(bound: Bound, shared: Arc<Shared>, guard: TaskGuard) {
    let Bound {
        role,
        socket,
        router,
        tls,
    } = bound;
    if shared.stopping() {
        drop(socket);
        drop(router);
        // 从未交给HTTP框架，因此确定没有由本监听产生的在途请求。
        guard.complete(Ok(()), true);
        return;
    }
    let socket = match tokio::net::TcpListener::from_std(socket) {
        Ok(socket) => socket,
        Err(error) => {
            guard.complete(
                Err(format!("{}异步监听创建失败: {error}", role.label())),
                true,
            );
            return;
        }
    };
    if shared.stopping() {
        drop(socket);
        drop(router);
        guard.complete(Ok(()), true);
        return;
    }
    let stop = shared.clone();
    let socket = ObservedListener {
        socket,
        shared: shared.clone(),
        role,
        recovery: AcceptRecovery::default(),
    };
    // TapIo 保留 SocketAddr，可信反代判断仍使用原始 TCP 对端。
    let shutdown = async move {
        stop.requested().await;
    };
    let result = if let Some(acceptor) = tls {
        let router = router.layer(axum::middleware::from_fn(tls::https_context));
        let socket = TlsListener::new(socket, acceptor)
            .tap_io(|_: &mut tokio_rustls::server::TlsStream<tokio::net::TcpStream>| {});
        axum::serve(socket, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(shutdown)
            .await
    } else {
        let socket = socket.tap_io(|_: &mut tokio::net::TcpStream| {});
        axum::serve(socket, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(shutdown)
            .await
    };
    let confirmed = result.is_ok();
    let result = result.map_err(|error| format!("{}服务异常退出: {error}", role.label()));
    // axum 0.8.9正常返回前关闭accept并等连接任务退出；panic/drop由外层guard记未知。
    guard.complete(result, confirmed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    /// fd 用尽。std 没有稳定的 ErrorKind 区分它（TooManyOpenFiles 尚未稳定），
    /// 所以各平台都按原始错误码构造：unix 取 libc 常量，Windows 取 WinSock 的数值
    /// （本 crate 没有链 WinSock 绑定）。
    fn emfile_error() -> std::io::Error {
        #[cfg(unix)]
        let errno = libc::EMFILE;
        #[cfg(windows)]
        let errno = 10024; // WSAEMFILE
        std::io::Error::from_raw_os_error(errno)
    }

    /// 各平台「进程资源暂时不够」的 accept 错误：fd（单个进程 / 整个系统）、缓冲区、内存。
    fn resource_shortage_errors() -> Vec<std::io::Error> {
        let mut errors = vec![
            emfile_error(),
            std::io::Error::from(std::io::ErrorKind::OutOfMemory),
        ];
        #[cfg(unix)]
        errors.extend(
            [libc::ENFILE, libc::ENOBUFS]
                .into_iter()
                .map(std::io::Error::from_raw_os_error),
        );
        #[cfg(windows)]
        // WSAENOBUFS
        errors.extend([10055i32].into_iter().map(std::io::Error::from_raw_os_error));
        errors
    }

    /// 监听套接字本身坏了（不是套接字）：重试没有意义。
    fn broken_listener_error() -> std::io::Error {
        #[cfg(unix)]
        let errno = libc::ENOTSOCK;
        #[cfg(windows)]
        let errno = 10038; // WSAENOTSOCK
        std::io::Error::from_raw_os_error(errno)
    }

    #[test]
    fn resource_shortage_accept_error_retries_instead_of_shutdown() {
        for error in resource_shortage_errors() {
            let AcceptFailure::Backoff(delay) = accept_failure(&error) else {
                panic!("{error} 是进程资源暂时不足，应当等一等再试，不该让监听失败");
            };
            // 等待要短到资源一放开就能接上，也要长到不在空转里打满 CPU。
            assert!(
                (Duration::from_millis(20)..=Duration::from_secs(1)).contains(&delay),
                "{error} 的等待时长 {delay:?} 过长或过短"
            );
        }
    }

    #[test]
    fn connection_jitter_accept_error_retries_without_shutdown() {
        for kind in [
            std::io::ErrorKind::ConnectionRefused,
            std::io::ErrorKind::ConnectionAborted,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::Interrupted,
        ] {
            let error = std::io::Error::from(kind);
            assert!(matches!(accept_failure(&error), AcceptFailure::Retry), "{kind:?}");
        }
    }

    #[test]
    fn broken_listener_accept_error_still_requests_shutdown() {
        for error in [broken_listener_error(), std::io::Error::other("监听已关闭")] {
            assert!(matches!(accept_failure(&error), AcceptFailure::Fatal), "{error}");
        }
    }

    #[tokio::test]
    async fn resource_shortage_accept_error_leaves_shutdown_unrequested() {
        let shared = Shared::isolated();
        let mut recovery = AcceptRecovery::default();
        assert!(recovery.absorb(&shared, Role::Main, &emfile_error()).await);
        assert!(!shared.stopping());
    }

    #[tokio::test]
    async fn broken_listener_accept_error_requests_shutdown() {
        let shared = Shared::isolated();
        let mut recovery = AcceptRecovery::default();
        assert!(!recovery.absorb(&shared, Role::Main, &broken_listener_error()).await);
        assert!(shared.stopping());
    }

    #[tokio::test]
    async fn backoff_for_resource_shortage_does_not_delay_shutdown() {
        let shared = Shared::isolated();
        let error = emfile_error();
        let mut recovery = AcceptRecovery::default();
        let wait = recovery.absorb(&shared, Role::Main, &error);
        tokio::pin!(wait);
        // 等待已经开始：此刻还没结束，也没有请求关停。
        assert_eq!(wait.as_mut().now_or_never(), None, "资源不足后不该立刻有结论");
        assert!(!shared.stopping());
        shared.request_shutdown();
        // 停止请求要立刻打断等待。不等等待自然结束，所以结论与机器快慢无关。
        assert_eq!(wait.as_mut().now_or_never(), Some(false), "停止请求必须打断等待");
    }

    /// 连接抖动：让出一次调度后继续，不等待、也不请求关停（与改动前相同）。
    #[tokio::test]
    async fn connection_jitter_absorbed_without_waiting_or_shutdown() {
        let shared = Shared::isolated();
        let mut recovery = AcceptRecovery::default();
        let error = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        assert!(recovery.absorb(&shared, Role::Main, &error).await, "连接抖动后监听应当继续");
        assert!(!shared.stopping());
    }

    #[test]
    fn shortage_log_is_claimed_at_intervals() {
        let start = Instant::now();
        let mut recovery = AcceptRecovery::default();
        // 第一次立刻记，运维才知道新连接为什么进不来。
        assert!(recovery.claim_shortage_log(start), "第一次资源不足必须记日志");
        // 之后间隔内的反复是同一件事：连接数在 fd 上限附近抖动时每次等待都会撞上，不能逐次记。
        assert!(!recovery.claim_shortage_log(start + Duration::from_millis(100)));
        assert!(!recovery.claim_shortage_log(start + SHORTAGE_LOG_INTERVAL - Duration::from_millis(1)));
        // 一直没恢复要按时再报，否则看不出它还没好。
        assert!(recovery.claim_shortage_log(start + SHORTAGE_LOG_INTERVAL), "到间隔必须再报一次");
        assert!(!recovery.claim_shortage_log(start + SHORTAGE_LOG_INTERVAL + Duration::from_millis(100)));
    }
}
