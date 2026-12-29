//! 后端（进程内 HTTP 服务器）生命周期管理。
//!
//! ── 与旧版本的根本区别 ──────────────────────────────────────
//! 旧实现是「探测 3065，没在跑就拉起随包分发的 node.exe + server.cjs」：
//! 它能复用用户手工 `npm start` 起的服务，也在退出时杀自己拉起的子进程。
//!
//! 现在网关就是本进程内的 HTTP 服务器（见 `crate::server`），因此：
//!   1. **必须自己 bind 成功**。「探测到端口已被占用就复用」的逻辑取消了 ——
//!      功能都在本进程里，复用别人的端口等于把自己的管理 API 交给一个
//!      不受控的进程（版本可能不匹配，行为也无从保证）。端口被占用时直接
//!      报错并提示用户结束旧网关，比「看起来启动成功、实际连的是旧服务」安全得多。
//!   2. 退出先封闭启动并申请服务器停止，独立协调任务保留初始化和清理责任。
//!      同步 shutdown 只申请关闭；真正退出方须等待 shutdown_and_wait 的真实结果。
//!      本模块不执行窗口退出、重启或安装器动作。
//! 多个 ensure_ready 共享同一次启动，失败后不在同进程重建进程级单例。
//!
//! ── 升级迁移（1.0.x → 1.1.0）───────────────────────────────
//! 已装旧版的用户覆盖安装后，有两个遗留问题要在**新版首次启动**时自动处理：
//!   1. 旧版拉起的 node 子进程变孤儿继续监听 3065 → `reclaim_port_from_legacy`
//!      在确认是「自家旧版网关」后自动结束它（判定链见函数注释；只认旧版随包
//!      分发的 node.exe，本程序自己的任何实例都不在清理之列，见 `instance`）；
//!   2. 旧版安装目录里残留的 resources\node.exe（88MB）+ server.cjs 及 _up_\ui →
//!      Windows 安装版由 NSIS 钩子在提权安装/升级阶段清理；`cleanup_legacy_resources`
//!      仅作为普通可写目录的启动期兜底（无写入权限时静默跳过，不再报错）。
//! 两个都只在升级后的第一次启动有实际动作，正常启动零开销。

mod instance;
pub(crate) mod lifecycle;

use std::collections::HashMap;
#[cfg(windows)]
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tauri::AppHandle;

// 端口归属查询与进程树结束改用 Win32 API 的原因见 Cargo.toml 里 windows-sys
// 依赖处的说明：外部命令（taskkill / powershell）的字符串与进程创建行为会被
// 杀软的流量拦截木马启发式命中。这里按需导入，非 Windows 平台不带这份依赖。
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
};
#[cfg(windows)]
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCP6ROW_OWNER_PID, MIB_TCP_STATE_LISTEN,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_CLASS, TCP_TABLE_OWNER_PID_LISTENER,
};
#[cfg(windows)]
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};

use crate::gateway::{local_client, proxy_port};
use crate::port_conflict::{ConflictKind, Occupant, PortConflict, StartupFailure};
use crate::settings;
use crate::server;
use crate::state::AppState;

/// 启动等待上限。
///
/// 进程内服务器正常 bind + 首次 /health 只需毫秒级，但冷启动并发拉起插件宿主、
/// SQLite 维护或遇到杀软扫描时可能短暂拥塞；放宽到 15 秒（单次探活 3 秒），
/// 避免系统繁忙时误判为「网关启动失败」。
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const HEALTH_TIMEOUT: Duration = Duration::from_millis(3000);
const HEALTH_INTERVAL: Duration = Duration::from_millis(120);

/// 探测本机网关是否已就绪（只看能否拿到 /health 响应）。
///
/// 同时被 `commands::backend_status` 使用（前端启动阶段显示「服务已就绪」提示），
/// 因此保持为公开函数、语义不变：能拿到 2xx 就算就绪。
pub async fn is_ready(port: u16) -> bool {
    let Ok(client) = local_client() else {
        return false;
    };
    matches!(
        client.get(format!("http://127.0.0.1:{port}/health")).timeout(HEALTH_TIMEOUT).send().await,
        Ok(response) if response.status().is_success()
    )
}

/// 网关端口上是否已有本程序的另一份实例在监听，是则返回它的 PID。
///
/// 单实例插件只在同一个登录会话内生效，另一个会话里的那一份要靠这里识别
/// （issue #737，判定见 `instance` 模块）。启动最早期的检查据此决定本次是否
/// 退出，必须早于任何初始化。
pub(crate) fn duplicate_instance() -> Option<u32> {
    instance::own_instance_on_port(proxy_port())
}

/// 确保后端可用：构造服务状态 → 绑定端口 → 异步 accept 循环 → 本地自检。
///
/// 失败返回 [`StartupFailure`]（调用方把它原样透给 UI 的 `backend:error` 事件
/// 与 `backend_status` 命令），不 panic —— release profile 是 panic=abort。
///
/// 为什么要带结构而不只是一句话：端口冲突有两种性质相反的原因（被别的进程占用
/// vs 落在系统保留段里），界面据此给的出路完全不同，而分类所需的 OS 错误码
/// 只有在 bind 失败的那一刻才拿得到。详见 `crate::port_conflict`。
pub async fn ensure_ready(app: &AppHandle) -> Result<(), StartupFailure> {
    lifecycle::ensure_ready(app).await
}

// 仅由独立启动任务调用；已在任何读取设置/await前领取唯一启动资格。
async fn start_once(app: &AppHandle, start: &lifecycle::Startup) -> Result<(), StartupFailure> {
    start.check_open()?;
    let port = proxy_port();

    // ── 监听地址：本机回环（默认）或全网卡（局域网访问，issue #48）──────
    // 与端口同属「bind 之前必须读到」的启动设置，因此也走 settings::load。
    // 开启后的安全闸门在下面 bootstrap 之后按同一份设置装配。
    let lan = settings::load();
    let host = if lan.lan_access {
        std::net::IpAddr::from([0, 0, 0, 0])
    } else {
        std::net::IpAddr::from([127, 0, 0, 1])
    };

    // 起服务：日志库与配置在这里初始化（bootstrap 内部完成）。
    // 失败一律原样返回：`bootstrap` 只在「本该执行的目录迁移没有执行」（防御性
    // 校验，见那边的注释）或「库 schema 版本高于本程序」（通常是回退到了旧版本，
    // 用旧程序打开会把加密后的账号静默删除）时返回 Err。前者继续下去会把新配置
    // 目录建出来、让迁移永远无法重试；后者必须明确拒绝降级 —— 所以这里必须中断
    // 而不是带着错误往下走。
    // 桌面形态默认只听本机回环：管理 API 不出 127.0.0.1；用户显式开启
    // 「局域网访问」后绑 0.0.0.0，此时免鉴权语义由下面的闸门接管
    // （headless 形态由 agent2api-server 二进制按 AGENT2API_HOST 自行决定）。
    // 数据库迁移和历史回填会阻塞，不能占住处理 IPC 与启动等待的异步线程。
    let mut state = start.bootstrap(port, host).await?;
    start.check_open()?;

    // 访问控制与桌面壳使用同一份进程内会话状态。
    server::access::attach_db(state.db().cloned());
    server::access::load_ip_blacklist();
    server::access::load_ip_whitelist();
    server::access::load_safe_entry();

    // 管理界面（Tauri 窗口）跑在本机：OAuth 回调可以占本机登记端口，
    // 判据与监听地址解耦 —— 开了局域网访问（0.0.0.0）后依然成立。
    state.local_panel = true;

    // ── 桌面壳标志（Linux 上「挑哪个更新资产」的判据）──────────────
    // Linux 的桌面壳与容器 / headless 是**同一份编译目标**，而后端的更新检查
    // 必须知道「本进程有没有 GUI 壳」才能决定：桌面壳挑 deb / AppImage 安装包
    // 交给壳去装，容器挑服务端包原地替换（见 `update::version::desktop_shell`）。
    // 不置位时的行为与改造前一致（容器侧不变），所以这里只需壳自己声明。
    server::core::update::set_desktop_shell(true);

    // ── 局域网访问的安全闸门（headless 的同款语义，见 bin/agent2api-server）──
    // 监听一出回环，「一把 Key 都没有 → 全放行」的免鉴权语义不再成立：
    //   · /api/*：注册过管理员就要求会话或 Key（panel_auth 分支自动生效）；
    //     没注册过的异常态由未注册闸门兜住（除注册端点外全拒，fail-closed）。
    //   · /v1/*：没有任何启用的 Key 时拒绝转发（额度绝不对局域网开放）。
    // 正常路径下「先注册、后开启、重启生效」，到这里管理员必然已注册；
    // 闸门只对绕过界面的异常态兜底。
    if lan.lan_access {
        server::access::set_panel_gate(true);
        if !server::config::current().active_api_keys().is_empty() {
            server::logging::log("[Security]", "网络访问已开启：API Key 认证已启用");
        } else {
            server::access::set_v1_fail_closed(true);
            server::logging::log(
                "[Security]",
                "⚠️  网络访问已开启但尚未配置 API Key：/v1/* 暂时拒绝服务，请在「网关 Key」页创建第一把",
            );
        }
        // 网页管理面板（可选）：开发态直接读源码目录 ui/ 便于热调试；发布版直接复用
        // Tauri 编译期内嵌进可执行文件的界面资源，不再在安装目录重复放第二份 ui/。
        if lan.lan_panel {
            if cfg!(debug_assertions) {
                match resolve_dev_ui_dir() {
                    Some(dir) => state.set_ui_dir(dir),
                    None => server::logging::log(
                        "[Server]",
                        "⚠️  网页面板资源缺失：开发目录 ui/ 不存在，API 转发不受影响",
                    ),
                }
            } else {
                use server::EmbeddedUiAssets;
                let assets = TauriUiAssets::new(app.asset_resolver());
                if assets.etag("/index.html").is_some() {
                    state.set_ui_assets(Arc::new(assets));
                } else {
                    server::logging::log(
                        "[Server]",
                        "⚠️  网页面板内嵌资源缺失：网页管理面板无法托管（重装本程序可恢复），API 转发不受影响",
                    );
                }
            }
        }
    }

    // 端口已被占用：唯一合法的占用者是「本产品的旧版 node 网关」（升级场景），
    // 先尝试自动接管；接管不了（别的程序 / 用户手工起的服务）才走报错。
    // 这里不静默复用（见模块头部说明）—— 复用别人的端口等于把管理 API
    // 交给一个不受控的旧版本进程。
    let occupied = start.until_closing(is_ready(port)).await?;
    if occupied {
        start.check_open()?;
        let reclaimed = start.until_closing(reclaim_port_from_legacy(port)).await?;
        if !reclaimed {
            let occupant = occupant_of(port);
            return Err(StartupFailure::port(PortConflict::new(
                ConflictKind::Occupied,
                port,
                occupant,
                "端口上已有服务在响应",
            )));
        }
    }
    // bind与句柄发布之间不能丢失收尾责任；退出先到则拒绝bind，退出后到则立即停新句柄。
    start.bind(&state, port)?;

    // 本地自检：bind 成功不代表路由可用（例如路由构造期出错），
    // 因此仍然按旧版的「轮询 /health」风格确认端到端可用
    let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
    while std::time::Instant::now() < deadline {
        if start.until_closing(is_ready(port)).await? {
            start.check_open()?;
            crate::panel_session::ensure_local_access().map_err(StartupFailure::other)?;
            start.check_open()?;
            let scope = if lan.lan_access { "，网络访问已开启" } else { "" };
            server::logging::log("[Server]", &format!("服务已就绪（127.0.0.1:{port}{scope}）"));
            // 保留原升级清理行为；最终ready在独立启动任务的同一关闭门内发布。
            cleanup_legacy_resources();
            return start.check_open();
        }
        start.until_closing(tokio::time::sleep(HEALTH_INTERVAL)).await?;
    }
    Err(StartupFailure::other(format!(
        "服务启动超时（{port} 端口未就绪）：端口已绑定但健康检查未通过，请查看运行日志"
    )))
}

/// 局域网面板开发态使用的 `ui/` 静态目录。
///
/// 发布版已改为直接读取随程序打包的嵌入资源（见 [`TauriUiAssets`]），
/// 不再随安装包分发第二份磁盘 `ui/` 目录。
fn resolve_dev_ui_dir() -> Option<std::path::PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui");
    dir.is_dir().then_some(dir)
}

/// 桌面端内嵌静态资源适配器：把 Tauri 编译期内嵌的 `frontendDist` 暴露给局域网面板。
struct TauriUiAssets {
    resolver: tauri::AssetResolver<tauri::Wry>,
    etags: HashMap<String, String>,
}

impl TauriUiAssets {
    fn new(resolver: tauri::AssetResolver<tauri::Wry>) -> Self {
        let etags = resolver
            .iter()
            .map(|(key, bytes)| {
                let normalized = if key.starts_with('/') {
                    key.into_owned()
                } else {
                    format!("/{key}")
                };
                let etag = embedded_etag(&bytes);
                (normalized, etag)
            })
            .collect();
        Self { resolver, etags }
    }
}

impl server::EmbeddedUiAssets for TauriUiAssets {
    fn etag(&self, key: &str) -> Option<String> {
        self.etags.get(key).cloned()
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        let trimmed = key.strip_prefix('/').unwrap_or(key);
        self.resolver.get(trimmed.to_string()).map(|asset| asset.bytes)
    }
}

fn embedded_etag(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("W/\"{}-{:x}-{:x}\"", env!("CARGO_PKG_VERSION"), bytes.len(), hash)
}

/// 查端口上的监听进程（PID、镜像名、路径，以及两个身份标记）。
///
/// 查不到返回 None —— 这可能是因为权限不足（别人的进程），也可能因为端口
/// 根本没被进程占着（系统保留段就是这种：`netstat` 里空无一物）。两种情况
/// 都不该编造一个「占用者」出来。
pub fn occupant_of(port: u16) -> Option<Occupant> {
    let (pid, path) = listener_process(port)?;
    let name = Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.clone());
    let self_pid = std::process::id();
    Some(Occupant {
        pid,
        name,
        path: path.clone(),
        is_self: pid == self_pid || instance::same_executable(&path),
        system: inside_system_dir(&path),
    })
}

/// 结束占用端口的进程（含其子树），并在宽限期内确认端口真的释放。
///
/// **只结束 `occupant` 里那个 PID**，不做「按端口号无差别清理」：端口在两次
/// 查询之间易主时，无差别清理会杀掉一个无辜的进程。结束前由调用方（界面）
/// 把进程名与路径显示给用户确认 —— 这个函数本身不做询问，它是个动作。
///
/// 返回结束后的端口状态：`Ok(())` 表示端口已可 bind（可以重试启动了）；
/// Err 是仍然存在的冲突（例如系统保留段 —— 那里根本没有进程可杀）。
pub fn end_occupant(port: u16, occupant: &Occupant) -> Result<(), PortConflict> {
    // 本进程或本程序的另一份实例（issue #737）：一律拒绝结束（界面也不会给出按钮，这里是第二道闸）。
    if occupant.is_self || instance::same_executable(&occupant.path) {
        return Err(PortConflict::new(
            ConflictKind::Other,
            port,
            None,
            "该进程是本程序正在运行的实例，不能结束",
        ));
    }
    if occupant.system {
        return Err(PortConflict::new(
            ConflictKind::Other,
            port,
            None,
            "该进程属于系统组件，不应由本程序结束",
        ));
    }

    if !kill_process_tree(occupant.pid) {
        return Err(PortConflict::new(
            ConflictKind::Other,
            port,
            None,
            &format!(
                "结束进程失败（PID {}，{}）：可能权限不足，请以管理员身份重试",
                occupant.pid, occupant.name
            ),
        ));
    }

    server::logging::log(
        "[Server]",
        &format!(
            "已结束占用端口的进程（PID {}，{}）",
            occupant.pid, occupant.name
        ),
    );
    Ok(())
}

/// 结束进程后等端口释放：强杀后监听句柄立即关闭，但给安全软件拦截、
/// 进程退出钩子这类抖动留一个窗口。
///
/// 返回 Ok(()) 表示端口已可 bind；Err 是仍存在的冲突（附当前占用者）。
pub fn wait_port_released(port: u16) -> Result<(), PortConflict> {
    const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
    let deadline = std::time::Instant::now() + RELEASE_TIMEOUT;
    loop {
        match server::probe_port(port) {
            Ok(()) => return Ok(()),
            Err(conflict) => {
                if std::time::Instant::now() >= deadline {
                    // 超时：把当时查到的占用者带上，好让界面能如实说明现状
                    return Err(conflict.with_occupant(occupant_of(port)));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 升级迁移：把端口从「本产品的旧版 node 网关」手里收回来。
///
/// 旧版（1.0.x）被 NSIS 覆盖安装结束时，它拉起的 node 子进程会变成孤儿
/// 继续监听 3065 —— 新版进程内服务器 bind 失败，用户只能手动结束进程。
/// 这是历史上「升级时杀不掉 Node 程序」问题的残留路径，这里自动兜底。
///
/// 判定链**每一环都必须满足**才会动手，任何一环不成立都返回 false
/// （让调用方走端口占用的报错提示）：
///   1. 端口上的服务应答 /health 且 `product == "WorkBuddy"` —— 自家网关的
///      特征字段；别的程序恰好占了 3065 时绝不乱杀；
///   2. 监听该端口的进程，其可执行文件是**本应用安装目录里的 node.exe**
///      （即旧版随包分发的 resources\node.exe）。用户自己 `npm start` 起的
///      系统 node 在安装目录之外，本程序自己的实例（另一个登录会话里的那一份，
///      issue #737）则是 agent2api.exe —— 两者都只提示、不杀；
///   3. 结束进程树成功，且端口在宽限期内释放（旧服务的 /health 不再应答）。
async fn reclaim_port_from_legacy(port: u16) -> bool {
    if !health_reports_workbuddy(port).await {
        return false;
    }
    let Some((pid, exe_path)) = listener_process(port) else {
        server::logging::log(
            "[Server]",
            &format!("端口 {port} 上的服务疑似旧版网关，但查不到监听进程，需手动处理"),
        );
        return false;
    };
    if instance::same_executable(&exe_path) {
        server::logging::log(
            "[Server]",
            &format!(
                "端口 {port} 已被本程序的另一份实例占用（PID {pid}），不自动结束 —— \
                 它通常在另一个登录会话里，请先从那一侧的托盘退出"
            ),
        );
        return false;
    }
    if !instance::is_legacy_node_runtime(&exe_path) {
        server::logging::log(
            "[Server]",
            &format!(
                "端口 {port} 被 WorkBuddy 网关占用，但进程不是本应用安装目录里的 node.exe（{exe_path}），\
                 不自动结束 —— 可能是你自己用 npm start 起的服务"
            ),
        );
        return false;
    }

    server::logging::log(
        "[Server]",
        &format!("检测到旧版网关仍在运行（PID {pid}），正在自动结束（升级迁移）…"),
    );
    let killed = kill_process_tree(pid);
    if !killed {
        server::logging::log("[Server]", "结束旧版网关进程失败，需手动处理");
        return false;
    }

    // 等端口真正释放再放行：强杀后监听句柄立即关闭，但给安全软件拦截、
    // 进程退出钩子这类抖动留 5 秒窗口
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !is_ready(port).await {
            server::logging::log("[Server]", "已自动结束旧版网关进程（升级迁移）");
            return true;
        }
        if std::time::Instant::now() >= deadline {
            server::logging::log("[Server]", "旧版网关进程已结束但端口迟迟未释放");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// 结束进程树（等价于 `taskkill /PID <pid> /T /F`）。
///
/// 用 Toolhelp 快照 + TerminateProcess 而不是 spawn taskkill：后者会在二进制里
/// 留下 `taskkill` 字符串与进程创建行为，与「监听本地端口」叠加正好命中杀软
/// 对流量拦截类木马的启发式（详见 Cargo.toml 中 windows-sys 依赖处的说明）。
#[cfg(windows)]
fn kill_process_tree(pid: u32) -> bool {
    // 先把整棵子树收集完再动手：一旦结束父进程，子进程会变成孤儿（父 PID 指向
    // 一个已消失的进程），快照里就再也还原不出这层父子关系了。
    // 结束顺序与 taskkill /T 一致：先子孙、最后目标本身。
    let mut descendants = descendant_pids(pid);
    descendants.reverse();
    for child in descendants {
        // 子进程结束失败不影响主进程的结果判定：旧实现的 taskkill /T 同样容忍
        // 「部分子进程已退出 / 权限不足打不开」这类情况。
        terminate_process(child);
    }
    terminate_process(pid)
}

#[cfg(not(windows))]
fn kill_process_tree(_pid: u32) -> bool {
    // 本项目只发布 Windows 版；桩实现让本文件保持跨平台可编译。
    false
}

/// 收集 `root` 的全部后代 PID（不含 `root` 自身）。
#[cfg(windows)]
fn descendant_pids(root: u32) -> Vec<u32> {
    // 一次快照读全表，比递归时反复枚举快照便宜；更重要的是避免「父进程已退出、
    // 关系断裂」导致漏杀。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        // 拿不到快照只能退化成「只结束目标进程」——进程可能确实没有子进程，
        // 所以这里不能当作失败。
        return Vec::new();
    }

    // dwSize 必须先填结构体大小，否则 Process32FirstW 会直接失败。
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while has_entry {
        children_by_parent
            .entry(entry.th32ParentProcessID)
            .or_default()
            .push(entry.th32ProcessID);
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };

    // HashSet 既去重也防环：PID 复用期间可能出现自指的父子关系，防一手免得死循环。
    // 环里可能绕回 root 自身，必须排除 —— 否则 root 会被当成后代多杀一次，
    // 最后那次 terminate_process(root) 就会因为进程已消失而误判为失败。
    let mut seen: HashSet<u32> = HashSet::new();
    let mut pending = vec![root];
    let mut result = Vec::new();
    while let Some(current) = pending.pop() {
        let Some(children) = children_by_parent.get(&current) else {
            continue;
        };
        for &child in children {
            if child == root || child == 0 || !seen.insert(child) {
                continue;
            }
            result.push(child);
            pending.push(child);
        }
    }
    result
}

/// 结束单个进程；失败（打不开句柄 / 结束被拒）返回 false。
#[cfg(windows)]
fn terminate_process(pid: u32) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    unsafe { CloseHandle(handle) };
    ok != 0
}

/// 监听该端口的进程（PID + 可执行文件路径）。
///
/// 用 GetExtendedTcpTable 取代原来的 `powershell Get-NetTCPConnection`：既是
/// 杀软误报的根源（powershell 字符串 + 进程创建），也省掉一次解释器冷启动。
/// 表类型用 TCP_TABLE_OWNER_PID_LISTENER（只列监听态），比 ALL 少遍历大量
/// 已建立连接。IPv4 查不到再兜底查 IPv6 —— 本程序与旧版网关都是 IPv4，
/// IPv6 只覆盖「用户手工用 ::1 起了旧服务」这种边角情况。
#[cfg(windows)]
fn listener_process(port: u16) -> Option<(u32, String)> {
    let pid = listener_pid(AF_INET as u32, port).or_else(|| listener_pid(AF_INET6 as u32, port))?;
    let path = process_image_path(pid)?;
    Some((pid, path))
}

#[cfg(not(windows))]
fn listener_process(_port: u16) -> Option<(u32, String)> {
    // 本项目只发布 Windows 版；桩实现让本文件保持跨平台可编译。
    None
}

/// 在指定地址族的监听表里找出占用 `port` 的 PID。
#[cfg(windows)]
fn listener_pid(family: u32, port: u16) -> Option<u32> {
    let buffer = tcp_listener_table(family)?;

    if family == AF_INET as u32 {
        let table = buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        // 表声明里 table 只有 1 项，真实条目数由 dwNumEntries 给出，所以先取首行
        // 地址再按条目数切成切片遍历（IPv4 行是 6 个 u32，布局与声明完全一致）。
        let rows = unsafe {
            std::slice::from_raw_parts(
                std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_OWNER_PID>(),
                (*table).dwNumEntries as usize,
            )
        };
        return rows
            .iter()
            .find(|row| {
                row.dwState == MIB_TCP_STATE_LISTEN as u32 && tcp_port(row.dwLocalPort) == port
            })
            .map(|row| row.dwOwningPid);
    }

    let table = buffer.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
    // 同 IPv4：IPv6 行按 MIB_TCP6ROW_OWNER_PID 布局解释，端口字段同样取低位 ntohs。
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).table).cast::<MIB_TCP6ROW_OWNER_PID>(),
            (*table).dwNumEntries as usize,
        )
    };
    rows.iter()
        .find(|row| row.dwState == MIB_TCP_STATE_LISTEN as u32 && tcp_port(row.dwLocalPort) == port)
        .map(|row| row.dwOwningPid)
}

/// 取监听表（`TCP_TABLE_OWNER_PID_LISTENER`）的原始字节。
///
/// 表是变长结构，只能两趟调用：第一趟传空指针探大小（返回
/// ERROR_INSUFFICIENT_BUFFER，同时把所需字节数写进 size），第二趟拿按大小分配好
/// 的缓冲区去填。缓冲区用 `Vec<u32>` 而不是 `Vec<u8>`：表的行只含 u32 字段
/// （对齐要求 4），用 u32 承载才能保证把裸缓冲区解释成表时指针对齐是成立的。
#[cfg(windows)]
fn tcp_listener_table(family: u32) -> Option<Vec<u32>> {
    let class: TCP_TABLE_CLASS = TCP_TABLE_OWNER_PID_LISTENER;
    let mut size: u32 = 0;
    // 探大小：null 指针必然失败，只看它回填的 size
    let probe = unsafe { GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, family, class, 0) };
    if probe != ERROR_INSUFFICIENT_BUFFER || size == 0 {
        return None;
    }

    let mut buffer = vec![0u32; size as usize / 4 + 1];
    // 第二趟按缓冲区真实字节数报 size（比探测值多出补齐的零头），避免 API
    // 认为缓冲区比实际更大
    let mut capacity = std::mem::size_of_val(buffer.as_slice()) as u32;
    let filled =
        unsafe { GetExtendedTcpTable(buffer.as_mut_ptr().cast(), &mut capacity, 0, family, class, 0) };
    if filled != ERROR_SUCCESS {
        return None;
    }
    Some(buffer)
}

/// 结构体里的端口是「网络字节序值放在 u32 高位」的形态，取低 16 位再 ntohs。
#[cfg(windows)]
fn tcp_port(raw: u32) -> u16 {
    u16::from_be((raw & 0xFFFF) as u16)
}

/// 进程的可执行文件绝对路径（拿不到路径返回 None，不回退到任何外部命令）。
#[cfg(windows)]
fn process_image_path(pid: u32) -> Option<String> {
    // PROCESS_QUERY_LIMITED_INFORMATION：Vista 之后的最低查询权限，对「同用户但
    // 完整性级别不同」的进程（旧版网关就是这种）也能成功打开，足以拿路径。
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }

    // 成功时 length 是不含结尾 NUL 的字符数。
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// 端口上的服务是否是 WorkBuddy 网关（读 /health 的 product 特征字段）。
async fn health_reports_workbuddy(port: u16) -> bool {
    let Ok(client) = local_client() else {
        return false;
    };
    let Ok(response) = client.get(format!("http://127.0.0.1:{port}/health")).timeout(HEALTH_TIMEOUT).send().await
    else {
        return false;
    };
    let Ok(payload) = response.json::<serde_json::Value>().await else {
        return false;
    };
    payload.get("product").and_then(|value| value.as_str()) == Some("WorkBuddy")
}

/// 进程的可执行文件是否位于系统目录（`%SystemRoot%`）之内。
///
/// 用来拦下「结束进程」按钮：svchost 这类系统组件既可能承载别的服务，
/// 也不该由本程序去结束。拿不到系统目录时保守返回 true（宁可少杀一个，
/// 也不要误杀系统进程 —— 这条判据的误判代价是不对称的）。
fn inside_system_dir(candidate: &str) -> bool {
    let Ok(root) = std::env::var("SystemRoot") else {
        return true;
    };
    let Ok(root) = std::fs::canonicalize(root) else {
        return true;
    };
    let Ok(target) = std::fs::canonicalize(candidate) else {
        return false;
    };
    target.starts_with(root)
}

/// 清理旧版安装目录里残留的 Node 运行时与磁盘界面副本（启动期兜底）。
///
/// Windows 系统盘安装目录（Program Files）平时对普通进程只读，清理主要由
/// NSIS 安装/升级钩子在提权阶段完成；本函数主要覆盖普通可写目录场景。
/// 遇到无写入权限（`PermissionDenied`）时安静跳过且仅写调试日志，避免每次
/// 启动都在系统事件里刷出「拒绝访问」红色错误。
fn cleanup_legacy_resources() {
    let Some(install_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return;
    };
    cleanup_legacy_resources_in(&install_dir);
}

fn cleanup_legacy_resources_in(install_dir: &Path) {
    let resources = install_dir.join("resources");
    let mut removed_resource = false;
    for name in ["node.exe", "server.cjs"] {
        let target = resources.join(name);
        if !target.exists() {
            continue;
        }
        let ok_msg = format!("已清理旧版残留的资源文件（升级迁移）: {name}");
        match remove_legacy_target(&target, false, &ok_msg, &format!("旧版残留 {name}")) {
            Ok(()) => removed_resource = true,
            Err(true) => return,
            Err(false) => {}
        }
    }
    if removed_resource {
        let _ = std::fs::remove_dir(&resources);
    }

    // 旧版曾把 ../ui 拷贝到 _up_/ui；外层还含新版协议（_up_/_up_），仅在空时移除 _up_。
    let legacy_up = install_dir.join("_up_");
    let legacy_ui = legacy_up.join("ui");
    if legacy_ui.is_dir()
        && remove_legacy_target(&legacy_ui, true, "已清理旧版残留的磁盘界面副本（_up_/ui）", "旧版磁盘界面副本（_up_/ui）").is_ok()
    {
        let _ = std::fs::remove_dir(&legacy_up);
    }
}

/// 删除单个旧版残留目标；无权限返回 `Err(true)`（调用方可早退），其余错误返回 `Err(false)`。
fn remove_legacy_target(target: &Path, is_dir: bool, ok_msg: &str, label: &str) -> Result<(), bool> {
    let result = if is_dir { std::fs::remove_dir_all(target) } else { std::fs::remove_file(target) };
    match result {
        Ok(()) => {
            server::logging::log("[Server]", ok_msg);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            server::logging::verbose("[Server]", &format!("跳过清理{label}（当前进程无写入权限，将在下次安装或升级时自动清理）"));
            Err(true)
        }
        Err(error) => {
            server::logging::verbose("[Server]", &format!("暂未清理{label}（下次启动或升级再试）: {error}"));
            Err(false)
        }
    }
}

/// 兼容同步退出入口：只申请关闭，不代表初始化、HTTP或插件清理已完成。
/// 真正退出/重启的调用方必须改为等待 shutdown_and_wait；本模块不执行最终退出。
pub fn shutdown(state: &AppState) {
    if !crate::remote::remote() { lifecycle::request_shutdown(&state.backend); }
}

/// 申请并等待同一次关闭；等待者取消不会取消后台清理，失败仍保留旧句柄。
pub async fn shutdown_and_wait(state: &AppState) -> Result<(), String> {
    if crate::remote::remote() { return Ok(()); }
    lifecycle::shutdown_and_wait(&state.backend).await
}

pub fn is_closing(state: &AppState) -> bool {
    if crate::remote::remote() { return false; }
    lifecycle::is_closing(&state.backend)
}

pub fn is_draining_cutoff(state: &AppState) -> bool {
    if crate::remote::remote() { return false; }
    lifecycle::is_draining_cutoff(&state.backend)
}

pub fn pending_blockers(state: &AppState) -> Vec<&'static str> {
    if crate::remote::remote() { return Vec::new(); }
    lifecycle::pending_blockers(&state.backend)
}

pub fn trigger_force_cleanup(state: &AppState) {
    if crate::remote::remote() { return; }
    lifecycle::trigger_force_cleanup(&state.backend);
}

/// 只有本轮启动成功且未进入关闭时才返回端口；不以空句柄或旧健康检查推断状态。
#[allow(dead_code)]
pub fn running_port(state: &AppState) -> Option<u16> {
    lifecycle::running_port(&state.backend)
}

#[cfg(test)]
mod tests {
    use super::cleanup_legacy_resources_in;

    #[test]
    fn cleanup_legacy_resources_cleans_legacy_and_preserves_licenses() {
        let root = std::env::temp_dir().join(format!("agent2api-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let resources = root.join("resources");
        let legacy_ui = root.join("_up_").join("ui");
        let keep_licenses = root.join("_up_").join("_up_");
        for dir in [&resources, &legacy_ui, &keep_licenses] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(resources.join("node.exe"), b"stub").unwrap();
        std::fs::write(resources.join("server.cjs"), b"stub").unwrap();
        std::fs::write(legacy_ui.join("index.html"), b"<html></html>").unwrap();
        std::fs::write(keep_licenses.join("LICENSE"), b"AGPL").unwrap();

        cleanup_legacy_resources_in(&root);
        assert!(!resources.exists() && !legacy_ui.exists() && keep_licenses.join("LICENSE").is_file());

        std::fs::remove_dir_all(&keep_licenses).unwrap();
        std::fs::create_dir_all(&legacy_ui).unwrap();
        std::fs::write(legacy_ui.join("app.js"), b"console.log(1)").unwrap();
        cleanup_legacy_resources_in(&root);
        assert!(!root.join("_up_").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
