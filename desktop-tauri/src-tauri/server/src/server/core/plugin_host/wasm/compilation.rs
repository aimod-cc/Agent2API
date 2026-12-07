use std::io::Read;
use std::path::PathBuf;
use std::sync::{atomic::{AtomicU8, Ordering}, OnceLock};

use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use wasmtime::{Cache, CacheConfig, Config, Engine, InstanceAllocationStrategy, Module, PoolingAllocationConfig};

mod private;

static ALLOCATION: AtomicU8 = AtomicU8::new(0);
pub(super) const MAX_WASM_STACK_BYTES: usize = 512 * 1024;
const MAX_WASM_MEMORY_BYTES: usize = super::manifest::PEAK_MEMORY_MIB * 1024 * 1024;

pub(super) fn allocation() -> &'static str {
    match ALLOCATION.load(Ordering::Acquire) {
        1 => "pooling",
        2 => "on_demand",
        _ => "not_initialized",
    }
}

/// 探测当前环境是否能安全执行原生 JIT 的多线程指令流水线刷新。
///
/// ── 根因（Issue #767）───────────────────────────────────────
/// 在 `aarch64` Linux / Android 上，wasmtime 将 JIT 代码页设为可执行后会调用
/// `wasmtime_internal_jit_icache_coherence::pipeline_flush_mt()`，内部发起 Linux
/// `SYS_membarrier`（先 `PRIVATE_EXPEDITED_SYNC_CORE`，遇 `EPERM` 注册后重试，遇
/// `EINVAL` 退回 `GLOBAL`）。老旧内核、裁剪内核或受限容器 seccomp 返回 `ENOSYS`
/// （或拦截后的 `EPERM`）时，wasmtime 会直接 panic 并导致 `panic=abort` 进程崩溃。
///
/// 提前做同口径探测：不支持时把 target 切到同位宽同字节序的 Pulley 解释器
/// （如 `pulley64`），产物 `.text` 带 `SH_WASMTIME_NOT_EXECUTED` 标志，发布时跳过
/// `make_executable` 与 `pipeline_flush_mt`，彻底避开崩溃；正常环境仍走原生 JIT。
#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
fn probe_native_jit_pipeline_flush() -> Result<(), String> {
    const MEMBARRIER_CMD_GLOBAL: libc::c_int = 1;
    const MEMBARRIER_CMD_PRIVATE_EXPEDITED_SYNC_CORE: libc::c_int = 32;
    const MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED_SYNC_CORE: libc::c_int = 64;

    fn membarrier(cmd: libc::c_int) -> std::io::Result<()> {
        let res = unsafe { libc::syscall(libc::SYS_membarrier, cmd, 0 as libc::c_int) };
        if res == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    match membarrier(MEMBARRIER_CMD_PRIVATE_EXPEDITED_SYNC_CORE) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
            membarrier(MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED_SYNC_CORE)
                .and_then(|()| membarrier(MEMBARRIER_CMD_PRIVATE_EXPEDITED_SYNC_CORE))
                .map_err(|err| err.to_string())
        }
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
            membarrier(MEMBARRIER_CMD_GLOBAL).map_err(|err| err.to_string())
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(not(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
)))]
fn probe_native_jit_pipeline_flush() -> Result<(), String> {
    Ok(())
}

fn pulley_host_target() -> &'static str {
    match (cfg!(target_pointer_width = "64"), cfg!(target_endian = "big")) {
        (true, false) => "pulley64",
        (true, true) => "pulley64be",
        (false, false) => "pulley32",
        (false, true) => "pulley32be",
    }
}

fn native_jit_fallback_reason() -> Option<&'static str> {
    static REASON: OnceLock<Option<String>> = OnceLock::new();
    REASON
        .get_or_init(|| match probe_native_jit_pipeline_flush() {
            Ok(()) => None,
            Err(reason) => {
                crate::server::logging::log(
                    "[Plugin]",
                    &format!(
                        "⚠️ 当前 ARM64 Linux 内核或容器环境不支持 membarrier（{reason}），Wasm 引擎已自动切换为解释执行兼容模式（{}）",
                        pulley_host_target()
                    ),
                );
                Some(reason)
            }
        })
        .as_deref()
}

fn apply_pulley_target(config: &mut Config) -> Result<(), String> {
    let target = pulley_host_target();
    config
        .target(target)
        .map(|_| ())
        .map_err(|error| format!("配置 Wasm 解释执行目标（{target}）失败：{error}"))
}

pub(crate) fn configure_compatible_target(config: &mut Config) -> Result<bool, String> {
    if native_jit_fallback_reason().is_some() {
        apply_pulley_target(config)?;
        return Ok(true);
    }
    Ok(false)
}

fn engine() -> Result<Engine, String> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.async_support(true).consume_fuel(true).max_wasm_stack(MAX_WASM_STACK_BYTES).async_stack_zeroing(true)
            .memory_reservation(MAX_WASM_MEMORY_BYTES as u64).memory_guard_size(64 * 1024);
        configure_compatible_target(&mut config)
            .map_err(|error| format!("Wasm 运行环境初始化失败：{error}"))?;
        let mut fallback = config.clone();
        let pooling = cfg!(all(target_pointer_width = "64", target_os = "linux"));
        // Windows 表池会提前提交全部表空间；仅 Linux 使用大型底层池。
        if pooling {
            let count = crate::server::config::runtime_capacity::POOL_EXECUTIONS as u32;
            let mut pool = PoolingAllocationConfig::default();
            pool.total_core_instances(count).total_memories(count).total_tables(count * 2).total_stacks(count)
                .max_memory_size(MAX_WASM_MEMORY_BYTES).max_tables_per_module(2).table_elements(100_000)
                .max_unused_warm_slots(8).linear_memory_keep_resident(0)
                .table_keep_resident(0).async_stack_keep_resident(0).decommit_batch_size(1);
            config.memory_reservation(MAX_WASM_MEMORY_BYTES as u64).memory_guard_size(64 * 1024)
                .allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
        }
        let directory = crate::server::config::config_dir().join("wasm-cache");
        let cache = private::directory(&directory).and_then(|()| {
            let mut cache = CacheConfig::new();
            cache.with_directory(directory).with_files_total_size_soft_limit(512 * 1024 * 1024);
            Cache::new(cache).map_err(|error| error.to_string())
        });
        match cache {
            Ok(cache) => { fallback.cache(Some(cache.clone())); config.cache(Some(cache)); }
            Err(error) => crate::server::logging::log("[Plugin]", &format!("Wasm 编译缓存不可用，本次重新编译：{error}")),
        }
        match Engine::new(&config) {
            Ok(engine) => {
                ALLOCATION.store(if pooling { 1 } else { 2 }, Ordering::Release);
                Ok(engine)
            }
            Err(error) if pooling => {
                crate::server::logging::log("[Plugin]", &format!("Wasm 资源池初始化失败，改为独立按需分配：{error}"));
                Engine::new(&fallback).map(|engine| {
                    ALLOCATION.store(2, Ordering::Release);
                    engine
                }).map_err(|error| format!("Wasm 运行环境初始化失败：{error}"))
            }
            Err(error) => Err(format!("Wasm 运行环境初始化失败：{error}")),
        }
    }).clone()
}

fn slots() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map(usize::from).unwrap_or(2);
        Semaphore::new(cores.saturating_sub(1).clamp(1, 4))
    })
}

pub(super) async fn load(path: PathBuf, cancel: &CancellationToken) -> Result<(Module, String), String> {
    let permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("Wasm 插件已关闭".into()),
        permit = slots().acquire() => permit.map_err(|_| "Wasm 编译队列已关闭")?,
    };
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if cancel.is_cancelled() { return Err("Wasm 插件已关闭".into()); }
        let file = std::fs::File::open(&path).map_err(|_| "Wasm 文件不可读".to_string())?;
        let metadata = file.metadata().map_err(|_| "Wasm 文件不可读".to_string())?;
        const MAX_MODULE_BYTES: u64 = 16 * 1024 * 1024;
        if !metadata.is_file() { return Err("Wasm 入口必须是普通文件".into()); }
        if metadata.len() > MAX_MODULE_BYTES { return Err("Wasm 文件超过 16 MiB 上限".into()); }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_MODULE_BYTES + 1).read_to_end(&mut bytes).map_err(|_| "Wasm 文件不可读".to_string())?;
        if bytes.len() as u64 > MAX_MODULE_BYTES { return Err("Wasm 文件超过 16 MiB 上限".into()); }
        if !bytes.starts_with(b"\0asm\x01\0\0\0") { return Err("插件入口不是 Wasm 模块".into()); }
        // 摘要与缓存键均来自本次读取的原始模块；缓存不保存实例、账号或宿主权限。
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let engine = engine()?;
        if cancel.is_cancelled() { return Err("Wasm 插件已关闭".into()); }
        let module = Module::new(&engine, &bytes).map_err(|error| format!("Wasm 模块校验失败：{error}"))?;
        if cancel.is_cancelled() { return Err("Wasm 插件已关闭".into()); }
        Ok((module, digest))
    }).await.map_err(|_| "Wasm 编译任务中断".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::{Instance, Store};

    /// `(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))`
    const ADD_WASM: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,
        0x03, 0x02, 0x01, 0x00,
        0x07, 0x07, 0x01, 0x03, b'a', b'd', b'd', 0x00, 0x00,
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
    ];

    #[tokio::test]
    async fn pulley_async_and_sync_engines_compile_and_run_module() {
        let mut async_cfg = Config::new();
        async_cfg
            .async_support(true)
            .consume_fuel(true)
            .max_wasm_stack(MAX_WASM_STACK_BYTES)
            .async_stack_zeroing(true)
            .memory_reservation(MAX_WASM_MEMORY_BYTES as u64)
            .memory_guard_size(64 * 1024);
        apply_pulley_target(&mut async_cfg).expect("配置 async Pulley 目标应成功");
        let async_engine = Engine::new(&async_cfg).expect("创建 async Pulley 引擎应成功");
        assert!(async_engine.is_pulley());
        let module = Module::new(&async_engine, ADD_WASM).expect("编译 async Pulley 模块应成功");
        let mut store = Store::new(&async_engine, ());
        store.set_fuel(1_000_000).expect("设置 fuel 应成功");
        let instance = Instance::new_async(&mut store, &module, &[])
            .await
            .expect("实例化 async Pulley 模块应成功");
        let add = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, "add")
            .expect("导出函数 add 应存在");
        assert_eq!(add.call_async(&mut store, (20, 22)).await.expect("异步调用应成功"), 42);

        let mut sync_cfg = Config::new();
        sync_cfg
            .consume_fuel(true)
            .max_wasm_stack(512 * 1024)
            .memory_reservation(64 * 1024 * 1024)
            .memory_guard_size(64 * 1024);
        apply_pulley_target(&mut sync_cfg).expect("配置 sync Pulley 目标应成功");
        let sync_engine = Engine::new(&sync_cfg).expect("创建 sync Pulley 引擎应成功");
        assert!(sync_engine.is_pulley());
        let module = Module::new(&sync_engine, ADD_WASM).expect("编译 sync Pulley 模块应成功");
        let mut store = Store::new(&sync_engine, ());
        store.set_fuel(1_000_000).expect("设置 fuel 应成功");
        let instance = Instance::new(&mut store, &module, &[]).expect("实例化 sync Pulley 模块应成功");
        let add = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, "add")
            .expect("导出函数 add 应存在");
        assert_eq!(add.call(&mut store, (20, 22)).expect("同步调用应成功"), 42);
    }
}
