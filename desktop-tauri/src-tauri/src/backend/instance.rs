//! 「端口上监听的是谁」的判定：谁算本程序的另一份实例，谁才允许被自动结束。
//!
//! ── 为什么要把这两件事判清楚（issue #737）─────────────────
//! 防重复启动的互斥体属于登录会话内的命名空间（不带 `Global\` 前缀的命名
//! 内核对象只在创建它的会话里可见）。同一用户注销后重新登录 —— 远程桌面
//! 断开时被注销、再重连就是这种 —— 开机自启会在新会话里再拉起一份，单实例
//! 插件拦不住。而旧判定（「应答 WorkBuddy」+「位于安装目录内」）认不出新
//! 那份是自己人：应答与路径都和旧版遗留网关一致，正在服务的实例于是被当成
//! 旧版强制结束，用户看到的就是闪退。
//!
//! 两个判定都从 Win32 监听表取监听进程的可执行文件路径（`super::listener_process`）；
//! 非 Windows 平台查不到监听进程，两个判定恒为「不是」。

use std::path::{Path, PathBuf};

/// 端口上是否已有本程序的另一份实例在监听（通常是另一个登录会话里的那一份），
/// 是则返回它的 PID。
///
/// 供启动最早期的重复启动检查使用：那时单实例插件已经放行（同会话的重复启动
/// 到不了这里），所以查到的一定在另一个会话。必须早于任何初始化 —— 两份实例
/// 同时打开同一份数据库与插件注册表，不比「被误杀」轻。
pub(super) fn own_instance_on_port(port: u16) -> Option<u32> {
    let (pid, exe_path) = super::listener_process(port)?;
    same_executable(&exe_path).then_some(pid)
}

/// 监听进程是否是「允许自动结束」的那一类：只认 1.0.x 随包分发的
/// `resources\node.exe`（覆盖安装后变成孤儿、继续监听端口的旧版网关）。
///
/// 原判据是「可执行文件位于本应用安装目录内」，可本程序自己也装在那里 ——
/// 另一个登录会话里的实例同样满足。改成只认这一个文件名之后，本程序的任何
/// 实例、以及用户从安装目录里手工起的 headless 服务端，都不再是清理对象。
pub(super) fn is_legacy_node_runtime(exe_path: &str) -> bool {
    let Some(install_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    is_legacy_node(Path::new(exe_path), &install_dir)
}

/// `candidate` 与本程序的可执行文件是否是同一个文件。
///
/// 单独成一道闸、不靠上一条的白名单顺带排除：它要表达的是「不管判据怎么变，
/// 本程序自己永不自动结束」，写明了才不会被将来的改动悄悄放宽。
pub(super) fn same_executable(candidate: &str) -> bool {
    normalized_current_exe().is_some_and(|current| normalize(Path::new(candidate)) == Some(current))
}

/// `candidate` 是否是 `install_dir` 里的 `node.exe`。两侧都在这里规范化，
/// 调用方给原始路径即可。
fn is_legacy_node(candidate: &Path, install_dir: &Path) -> bool {
    let (target, install_dir) = (normalize(candidate), normalize(install_dir));
    let (Some(target), Some(install_dir)) = (target, install_dir) else {
        // 进程可能恰好在这两步之间退出了 —— 文件没了就当不匹配
        return false;
    };
    target.starts_with(&install_dir)
        && target.file_name().is_some_and(|name| name.to_string_lossy() == "node.exe")
}

fn normalized_current_exe() -> Option<PathBuf> {
    normalize(&std::env::current_exe().ok()?)
}

/// 化成可比较的形态：canonicalize 消除 8.3 短路径与 `\\?\` 前缀的形态差，
/// 再统一成小写 —— 两侧都经过这一步，文件系统怎么呈现大小写都无妨。
fn normalize(path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    Some(PathBuf::from(canonical.to_string_lossy().to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc::{TryRecvError, channel};
    use std::time::{Duration, Instant};

    #[test]
    fn only_node_inside_the_install_dir_is_a_legacy_gateway() {
        let root = std::env::temp_dir().join(format!("agent2api-instance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("install");
        let outside = root.join("outside");
        let nested = install.join("resources").join("server");
        for dir in [install.join("resources"), nested, outside.clone()] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(install.join("agent2api.exe"), b"stub").unwrap();
        std::fs::write(install.join("resources").join("node.exe"), b"stub").unwrap();
        std::fs::write(install.join("resources").join("server").join("node.exe"), b"stub").unwrap();
        std::fs::write(outside.join("node.exe"), b"stub").unwrap();

        // 1.0.x 随包分发的 node.exe：唯一允许自动结束的对象
        assert!(is_legacy_node(&install.join("resources").join("node.exe"), &install));
        assert!(is_legacy_node(&install.join("resources").join("server").join("node.exe"), &install));
        // 本程序自己：与旧版网关装在同一个目录里，不能被当成它
        assert!(!is_legacy_node(&install.join("agent2api.exe"), &install));
        // 用户自己 npm start 起的系统 node：在安装目录之外
        assert!(!is_legacy_node(&outside.join("node.exe"), &install));
        // 进程已退出、文件已不在
        assert!(!is_legacy_node(&install.join("resources").join("gone.exe"), &install));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn same_executable_matches_only_the_file_this_process_runs_from() {
        let current = std::env::current_exe().unwrap();
        assert!(same_executable(current.to_string_lossy().as_ref()));
        // 同名、但放在另一个目录里的文件：不是同一份程序
        let elsewhere = std::env::temp_dir()
            .join(format!("agent2api-instance-elsewhere-{}", std::process::id()))
            .join(current.file_name().unwrap());
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::write(&elsewhere, b"").unwrap();
        assert!(!same_executable(elsewhere.to_string_lossy().as_ref()));
        std::fs::remove_dir_all(elsewhere.parent().unwrap()).unwrap();
        assert!(!same_executable(""));
    }

    #[cfg(windows)]
    #[test]
    fn own_instance_is_found_through_the_real_listener_table() {
        // 本测试进程监听一个端口，它的「可执行文件」正是测试运行器本身：
        // 真实走一遍 监听表 → PID → 镜像路径 → 与 current_exe 比对。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(own_instance_on_port(port), Some(std::process::id()));

        let idle = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let idle_port = idle.local_addr().unwrap().port();
        drop(idle);
        assert_eq!(own_instance_on_port(idle_port), None);
    }

    #[test]
    fn reclaim_spares_a_gateway_running_this_executable() {
        // issue #737 的核心：端口上应答 WorkBuddy 的服务就是本程序自己的另一份
        // 实例时，不得被当成旧版遗留网关结束。测试进程自己充当那份实例 ——
        // 判定一旦失守，被结束的就是测试进程本身。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = channel::<()>();
        let health = std::thread::spawn(move || {
            let body = r#"{"product":"WorkBuddy"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline && !matches!(stopped.try_recv(), Err(TryRecvError::Disconnected)) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                        // 读完请求头再应答：带着未读数据关闭连接会被对端当成连接重置
                        let mut request = Vec::new();
                        let mut buffer = [0u8; 512];
                        while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                            match stream.read(&mut buffer) {
                                Ok(0) | Err(_) => break,
                                Ok(count) => request.extend_from_slice(&buffer[..count]),
                            }
                        }
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });

        let reclaimed = tauri::async_runtime::block_on(super::super::reclaim_port_from_legacy(port));
        drop(stop);
        health.join().unwrap();
        assert!(!reclaimed, "端口上是本程序自己的另一份实例，不得回收");
    }

    #[test]
    fn sibling_instance_is_protected_from_manual_end() {
        use crate::port_conflict::{ConflictKind, Occupant, PortConflict};

        let current = std::env::current_exe().unwrap();
        let path = current.to_string_lossy().to_string();
        let name = current
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let sibling_pid = std::process::id().wrapping_add(1);

        // 界面保护：端口冲突把另一份同程序实例记为 is_self，不给「结束占用进程」按钮
        let conflict = PortConflict::new(
            ConflictKind::Occupied,
            3065,
            Some(Occupant {
                pid: sibling_pid,
                name: name.clone(),
                path: path.clone(),
                is_self: true,
                system: false,
            }),
            "",
        );
        assert!(!conflict.can_end_occupant());
        assert!(conflict.message.contains("本程序") && conflict.message.contains("无需重复启动"));

        // 硬闸保护：即使调用方传入 is_self=false，只要路径指向本程序可执行文件，依然拒绝结束
        let unflagged = Occupant {
            pid: sibling_pid,
            name,
            path,
            is_self: false,
            system: false,
        };
        let error = super::super::end_occupant(3065, &unflagged)
            .expect_err("指向本程序可执行文件的另一份实例不得被手动结束");
        assert!(error.message.contains("不能结束"));
    }
}
