//! Agent2API 网关本体（独立 crate）。
//!
//! ── 本 crate 服务两种形态 ────────────────────────────────────
//!   · Tauri 桌面端：壳进程把本 crate 当库链接，网关作为进程内 HTTP
//!     服务器跑在 tauri 的 Tokio 运行时上（`server::start`）；
//!   · headless 服务器 / Docker：`agent2api-server` 二进制（`src/bin/`）
//!     自建 Tokio 运行时、自己托管管理界面（`server::static_files`），
//!     不链接任何 GUI 依赖。
//!
//! 模块结构是**刻意保留的一层壳**：`server/`、`port_conflict.rs` 的目录
//! 与文件名与拆分前（桌面 crate 的 `src/server`）完全一致，内部所有
//! `crate::server::…` / `crate::port_conflict::…` 路径零改动 —— 桌面侧
//! 用 `use agent2api_server as server` 重导出后，两边的既有路径都继续成立。
//!
//! ── 为什么 spawn 必须经由 [`spawn_task`] ─────────────────────
//! 拆分前模块里用的是 `tauri::async_runtime::spawn`（壳提供全局运行时，
//! 任意线程可调）；本 crate 不依赖 tauri，headless 又自带 `#[tokio::main]`
//! 运行时。统一入口 [`spawn_task`] 兼容两种宿主：
//!   · 已在 Tokio 运行时上下文里（桌面：任务跑在 tauri 运行时的工作
//!     线程上；headless：`#[tokio::main]`）→ 直接 `Handle::spawn`，
//!     任务落在**宿主**的运行时上，与拆分前行为一致；
//!   · 不在运行时上下文（从任意同步线程起后台任务）→ 落到惰性创建的
//!     全局运行时，**不会 panic** —— release 档是 panic=abort，
//!     一次误用就会带走整个进程，这正是拆分前统一走
//!     `tauri::async_runtime::spawn` 的原因，本入口继承同一保证。

pub mod paths;
pub mod port_conflict;
pub mod server;
pub mod web_shim;

#[cfg(test)]
mod test_support;

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::{Handle, Runtime};

/// 工作线程与阻塞池的栈大小（默认 64 MiB，可用环境变量覆盖）：
/// Thin LTO / 调试构建下加载与执行 Wasm 插件会超出默认的 2 MiB 栈空间
/// （`0xC00000FD STATUS_STACK_OVERFLOW`，注意这是**线程栈**不是堆内存，
/// 机器空闲也照崩）。
///
/// 实测记录（debug 构建）：
/// * 2 MiB（默认）——插件的 `init` 直接打穿；
/// * 8 MiB ——启动期仍崩；
/// * 16 MiB ——`wasm modelscope/init` 一处依旧溢栈（面包屑定位，见
///   `logging::stage`）；
/// * 32 MiB ——曾经稳定，但 beta 合并后逐个插件顺序 init 时再次溢栈
///   （崩在 `tokio-rt-worker`，面包屑停在 `wasm modelscope-intl/init` 附近）；
/// * **64 MiB ——完整跑完全部插件的 `init`，故取作默认值**。
///
/// 栈是**保留**的虚拟地址、按需提交，worker 与阻塞池的虚拟占用对物理内存
/// 几乎没影响；真要再往上，用 `AGENT2API_THREAD_STACK_MB`（8–128）即可，
/// 不必重新编译。
pub fn worker_stack_bytes() -> usize {
    // 32 MiB 在 beta 合并后已不够：实测同一份账号数据、同一个 debug 构建，
    // 32 MiB 启动到 `wasm modelscope-intl/init` 就 0xC00000FD，64 MiB 能完整
    // 跑完所有插件 init。release 的栈帧更小，但栈是保留虚拟地址、按需提交，
    // 统一 64 MiB 换取不同构建形态行为一致。
    let mb = std::env::var("AGENT2API_THREAD_STACK_MB").ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .map(|mb| mb.clamp(8, 128))
        .unwrap_or(64);
    mb * 1024 * 1024
}

/// 兼容旧调用的常量名（编译期默认值，实际取值见 [`worker_stack_bytes`]）。
pub const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// 惰性全局运行时：只承接「在非 Tokio 上下文里发起的后台任务」，
/// 正常路径（handler / 既有任务体内）不会碰到它。
static GLOBAL_RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// 构造网关共享配置的多线程 Tokio 运行时（工作线程与阻塞池均使用
/// [`worker_stack_bytes`] 指定的栈，默认 32 MiB）。
///
/// 桌面端、headless 入口与本 crate 的兜底运行时共用同一构造器，
/// 避免某一宿主形态遗漏栈配置。
pub fn build_runtime() -> std::io::Result<Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(worker_stack_bytes())
        .enable_all()
        .build()
}

/// 项目统一的 spawn 入口：桌面与 headless 共用（原
/// `tauri::async_runtime::spawn` 的替身，见 crate 文档头）。
pub fn spawn_task<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Handle::try_current() {
        Ok(handle) => handle.spawn(future),
        Err(_) => global_runtime().spawn(future),
    }
}

fn global_runtime() -> &'static Runtime {
    GLOBAL_RUNTIME.get_or_init(|| {
        build_runtime().expect("创建后台 Tokio 运行时失败")
    })
}
