//! 本机采集插件的独立断网 WASM 沙箱执行器。
//!
//! ── 安全边界 ──────────────────────────────────────────────────
//! 1. **零联网 / 零写盘 / 零环境变量 / 零进程启动**：只暴露 `clock.now`、`runtime.platform`、
//!    受 `PathGuard` 约束的 `fs.*`（严格只读）与 `sqlite.query`（严格只读快照 + 仅限 SELECT）。
//! 2. **静态导入校验**：只允许导入 `agent2api.call` 与 `agent2api.read`；拒绝一切 WASI 或外部导入。
//! 3. **资源限制**：强内存上限（`memory_mib`）、指令燃料（fuel）与单次宿主调用次数上限，
//!    防止死循环或异常插件拖慢主程序。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use rusqlite::types::{Value as SqlParam, ValueRef};
use serde_json::{json, Value};
use wasmtime::{Caller, Config, Engine, InstancePre, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder};

use super::manifest::{CollectorWasmManifest, COLLECTOR_ABI, MAX_MEMORY_MIB, MIN_MEMORY_MIB};
use super::roots::{display_path_string, PathGuard};
use super::sqlite_reader::{file_fingerprint, open_readonly_with_snapshot, ReadonlySqliteHandle};
use crate::server::logging;

pub const INFO_FUEL_BUDGET: u64 = 50_000_000;
pub const PREVIEW_FUEL_BUDGET: u64 = 500_000_000;
pub const SCAN_FUEL_BUDGET: u64 = 12_000_000_000;

const MAX_ABI_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_READ_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DIR_ENTRIES: usize = 50_000;
const MAX_DIR_DEPTH: usize = 12;
const MAX_SQLITE_ROWS: usize = 50_000;
const MAX_HOST_CALLS: u64 = 200_000;
const MAX_CACHED_SQLITE_CONNS: usize = 4;

struct CollectorState {
    capabilities: HashSet<String>,
    guard: PathGuard,
    limits: StoreLimits,
    reply: Vec<u8>,
    host_calls: u64,
    sqlite_cache: Vec<(PathBuf, ReadonlySqliteHandle)>,
}

struct CompiledCollector {
    pre: InstancePre<CollectorState>,
}

type CacheKey = (PathBuf, i64, u64);

fn engine() -> Result<Engine, String> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut config = Config::new();
            config
                .consume_fuel(true)
                .max_wasm_stack(512 * 1024)
                .memory_reservation((MAX_MEMORY_MIB * 1024 * 1024) as u64)
                .memory_guard_size(64 * 1024);
            if let Err(err) =
                crate::server::core::plugin_host::wasm::configure_compatible_target(&mut config)
            {
                return Err(format!("初始化本机采集 Wasm 引擎失败：{err}"));
            }
            let cache_dir = crate::paths::config_dir().join("wasm-collector-cache");
            if std::fs::create_dir_all(&cache_dir).is_ok() {
                let mut cache_cfg = wasmtime::CacheConfig::new();
                cache_cfg
                    .with_directory(cache_dir)
                    .with_files_total_size_soft_limit(128 * 1024 * 1024);
                if let Ok(cache) = wasmtime::Cache::new(cache_cfg) {
                    config.cache(Some(cache));
                }
            }
            Engine::new(&config).map_err(|err| format!("初始化本机采集 Wasm 引擎失败：{err}"))
        })
        .clone()
}

fn compiled_cache() -> &'static Mutex<HashMap<CacheKey, Arc<CompiledCollector>>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Arc<CompiledCollector>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_cache_for(wasm_path: &Path) {
    if let Ok(mut map) = compiled_cache().lock() {
        map.retain(|(p, _, _), _| p != wasm_path);
    }
}

fn verify_module_abi(module: &Module) -> Result<(), String> {
    for import in module.imports() {
        if import.module() != "agent2api" || !matches!(import.name(), "call" | "read") {
            return Err(format!(
                "采集插件导入了未授权的系统接口：{}.{}",
                import.module(),
                import.name()
            ));
        }
    }
    let exports: HashSet<&str> = module.exports().map(|e| e.name()).collect();
    for required in ["memory", "a2a_abi_version", "a2a_alloc", "a2a_call"] {
        if !exports.contains(required) {
            return Err(format!("采集插件缺少必需导出符号：{required}"));
        }
    }
    Ok(())
}

/// 在安装前校验原始 Wasm 字节的导入表与导出表。
pub fn validate_wasm_module(bytes: &[u8]) -> Result<(), String> {
    let eng = engine()?;
    let module = Module::new(&eng, bytes)
        .map_err(|err| format!("采集插件 Wasm 模块无效：{err}"))?;
    verify_module_abi(&module)
}

fn build_linker(eng: &Engine) -> Result<Linker<CollectorState>, String> {
    let mut linker: Linker<CollectorState> = Linker::new(eng);
    linker
        .func_wrap(
            "agent2api",
            "call",
            |mut caller: Caller<'_, CollectorState>, ptr: i32, len: i32| -> wasmtime::Result<i32> {
                let bytes = read_wasm_bytes(&mut caller, ptr, len)?;
                let input: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| wasmtime::Error::msg("采集插件宿主调用不是有效 JSON"))?;
                let method = input["method"]
                    .as_str()
                    .ok_or_else(|| wasmtime::Error::msg("采集插件宿主调用缺少 method"))?;
                let params = input["params"].clone();

                let state = caller.data_mut();
                state.host_calls = state.host_calls.saturating_add(1);
                if state.host_calls > MAX_HOST_CALLS {
                    return Err(wasmtime::Error::msg("采集插件宿主调用次数超出安全上限"));
                }
                let result = dispatch_host_call(state, method, &params);
                let envelope = match result {
                    Ok(val) => json!({ "result": val }),
                    Err((code, msg)) => json!({ "error": { "code": code, "message": msg } }),
                };
                let mut reply = serde_json::to_vec(&envelope)
                    .map_err(|_| wasmtime::Error::msg("采集插件宿主返回编码失败"))?;
                if reply.len() > MAX_ABI_MESSAGE_BYTES {
                    reply = serde_json::to_vec(&json!({
                        "error": {
                            "code": "too_large",
                            "message": "宿主单次返回内容超出 32 MiB 上限，请分页读取"
                        }
                    }))
                    .unwrap_or_else(|_| b"{\"error\":{\"code\":\"too_large\",\"message\":\"reply too large\"}}".to_vec());
                }
                let out_len = reply.len() as i32;
                caller.data_mut().reply = reply;
                Ok(out_len)
            },
        )
        .map_err(|err| format!("注册 Wasm 宿主调用接口失败：{err}"))?;

    linker
        .func_wrap(
            "agent2api",
            "read",
            |mut caller: Caller<'_, CollectorState>, ptr: i32, cap: i32| -> wasmtime::Result<i32> {
                let len = caller.data().reply.len();
                if ptr < 0 || cap < 0 || (cap as usize) < len {
                    return Err(wasmtime::Error::msg("采集插件接收缓冲区不足"));
                }
                let mem = wasm_memory(&mut caller)?;
                let reply = std::mem::take(&mut caller.data_mut().reply);
                mem.write(&mut caller, ptr as usize, &reply)?;
                Ok(len as i32)
            },
        )
        .map_err(|err| format!("注册 Wasm 宿主读取接口失败：{err}"))?;
    Ok(linker)
}

fn load_compiled(wasm_path: &Path) -> Result<Arc<CompiledCollector>, String> {
    let meta = std::fs::metadata(wasm_path)
        .map_err(|err| format!("找不到采集插件模块：{}（{err}）", wasm_path.display()))?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let key = (wasm_path.to_path_buf(), mtime_ms, meta.len());

    if let Ok(map) = compiled_cache().lock() {
        if let Some(cached) = map.get(&key) {
            return Ok(cached.clone());
        }
    }

    let bytes = std::fs::read(wasm_path)
        .map_err(|err| format!("读取采集插件模块失败：{err}"))?;
    let eng = engine()?;
    let module = Module::new(&eng, &bytes)
        .map_err(|err| format!("编译采集插件模块失败：{err}"))?;
    verify_module_abi(&module)?;
    let linker = build_linker(&eng)?;
    let pre = linker
        .instantiate_pre(&module)
        .map_err(|err| format!("预实例化采集插件失败：{err}"))?;
    let compiled = Arc::new(CompiledCollector { pre });

    if let Ok(mut map) = compiled_cache().lock() {
        map.retain(|(p, _, _), _| p != wasm_path);
        map.insert(key, compiled.clone());
    }
    Ok(compiled)
}

fn wasm_memory(caller: &mut Caller<'_, CollectorState>) -> wasmtime::Result<Memory> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| wasmtime::Error::msg("采集插件缺少内存导出"))
}

fn read_wasm_bytes(
    caller: &mut Caller<'_, CollectorState>,
    ptr: i32,
    len: i32,
) -> wasmtime::Result<Vec<u8>> {
    if ptr < 0 || len < 0 || (len as usize) > MAX_ABI_MESSAGE_BYTES {
        return Err(wasmtime::Error::msg("采集插件消息长度无效"));
    }
    let mem = wasm_memory(caller)?;
    let end = (ptr as usize)
        .checked_add(len as usize)
        .ok_or_else(|| wasmtime::Error::msg("采集插件内存越界"))?;
    let slice = mem
        .data(&*caller)
        .get(ptr as usize..end)
        .ok_or_else(|| wasmtime::Error::msg("采集插件内存越界"))?;
    Ok(slice.to_vec())
}

/// 在严格断网沙箱中调用一次本机采集插件方法。
pub fn invoke_collector(
    wasm_path: &Path,
    wasm_manifest: &CollectorWasmManifest,
    guard: &PathGuard,
    method: &str,
    params: Value,
    fuel_budget: u64,
) -> Result<Value, String> {
    let compiled = load_compiled(wasm_path)?;
    let eng = engine()?;
    let mem_mib = wasm_manifest
        .memory_mib
        .clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB);
    let limits = StoreLimitsBuilder::new()
        .memory_size(mem_mib * 1024 * 1024)
        .instances(1)
        .tables(4)
        .build();

    let state = CollectorState {
        capabilities: wasm_manifest.requires.iter().cloned().collect(),
        guard: guard.clone(),
        limits,
        reply: Vec::new(),
        host_calls: 0,
        sqlite_cache: Vec::new(),
    };
    let mut store = Store::new(&eng, state);
    store.limiter(|s| &mut s.limits);
    store
        .set_fuel(fuel_budget)
        .map_err(|err| format!("配置采集插件燃料上限失败：{err}"))?;

    let instance = compiled
        .pre
        .instantiate(&mut store)
        .map_err(|err| format!("实例化采集插件失败：{err}"))?;

    let abi_fn = instance
        .get_typed_func::<(), i32>(&mut store, "a2a_abi_version")
        .map_err(|_| "采集插件缺少 a2a_abi_version".to_string())?;
    let abi_ver = abi_fn
        .call(&mut store, ())
        .map_err(|err| format!("读取采集插件 ABI 版本失败：{err}"))?;
    if abi_ver != COLLECTOR_ABI as i32 {
        return Err(format!(
            "采集插件运行时 ABI（{abi_ver}）与主程序（{COLLECTOR_ABI}）不一致"
        ));
    }

    let request_bytes = serde_json::to_vec(&json!({ "method": method, "params": params }))
        .map_err(|err| format!("序列化采集插件请求失败：{err}"))?;
    if request_bytes.len() > MAX_ABI_MESSAGE_BYTES {
        return Err("采集插件输入超出 32 MiB 上限".into());
    }

    let alloc_fn = instance
        .get_typed_func::<i32, i32>(&mut store, "a2a_alloc")
        .map_err(|_| "采集插件缺少 a2a_alloc".to_string())?;
    let req_ptr = alloc_fn
        .call(&mut store, request_bytes.len() as i32)
        .map_err(|err| format!("采集插件分配内存失败：{err}"))?;
    if req_ptr <= 0 {
        return Err("采集插件拒绝分配输入缓冲区".into());
    }

    let mem = instance
        .get_memory(&mut store, "memory")
        .ok_or_else(|| "采集插件缺少 memory 导出".to_string())?;
    mem.write(&mut store, req_ptr as usize, &request_bytes)
        .map_err(|err| format!("写入采集插件输入失败：{err}"))?;

    let call_fn = instance
        .get_typed_func::<(i32, i32), i64>(&mut store, "a2a_call")
        .map_err(|_| "采集插件缺少 a2a_call".to_string())?;
    let packed = call_fn
        .call(&mut store, (req_ptr, request_bytes.len() as i32))
        .map_err(|err| {
            if matches!(err.downcast_ref::<wasmtime::Trap>(), Some(wasmtime::Trap::OutOfFuel)) {
                return "采集插件执行超时或超出计算上限，已强制中止".to_string();
            }
            let detail = format!("{err:#}");
            if detail.contains("fuel") {
                "采集插件执行超时或超出计算上限，已强制中止".to_string()
            } else {
                format!("采集插件执行失败：{detail}")
            }
        })?;

    let resp_ptr = (packed as u64 & 0xffff_ffff) as usize;
    let resp_len = ((packed as u64) >> 32) as usize;
    if resp_len == 0 || resp_len > MAX_ABI_MESSAGE_BYTES {
        return Err("采集插件返回内容长度无效".into());
    }
    let resp_bytes = mem
        .data(&store)
        .get(resp_ptr..resp_ptr.saturating_add(resp_len))
        .ok_or_else(|| "采集插件返回指针越界".to_string())?
        .to_vec();

    let envelope: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|err| format!("采集插件返回不是有效 JSON：{err}"))?;
    if let Some(err_obj) = envelope.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("采集插件返回未知错误");
        return Err(msg.to_string());
    }
    envelope
        .get("result")
        .cloned()
        .ok_or_else(|| "采集插件缺少 result 返回字段".to_string())
}

fn require_cap(state: &CollectorState, cap: &str) -> Result<(), (&'static str, String)> {
    if state.capabilities.contains(cap) {
        Ok(())
    } else {
        Err(("forbidden", format!("插件未声明 {cap} 权限")))
    }
}

fn dispatch_host_call(
    state: &mut CollectorState,
    method: &str,
    params: &Value,
) -> Result<Value, (&'static str, String)> {
    match method {
        "clock.now" => {
            require_cap(state, "clock.v1")?;
            Ok(json!(logging::now_ms()))
        }
        "runtime.platform" => {
            require_cap(state, "runtime.platform.v1")?;
            Ok(json!(match std::env::consts::OS {
                "windows" => "win",
                "macos" => "mac",
                "linux" => "linux",
                _ => "other",
            }))
        }
        "fs.stat" => {
            require_cap(state, "collector.fs.v1")?;
            host_fs_stat(&state.guard, params)
        }
        "fs.list_dir" => {
            require_cap(state, "collector.fs.v1")?;
            host_fs_list_dir(&state.guard, params)
        }
        "fs.read_file" => {
            require_cap(state, "collector.fs.v1")?;
            host_fs_read_file(&state.guard, params)
        }
        "sqlite.query" => {
            require_cap(state, "collector.sqlite.v1")?;
            host_sqlite_query(state, params)
        }
        _ => Err(("forbidden", format!("本机采集沙箱不支持宿主接口：{method}"))),
    }
}

fn host_fs_stat(guard: &PathGuard, params: &Value) -> Result<Value, (&'static str, String)> {
    let raw = params["path"]
        .as_str()
        .ok_or(("bad_params", "缺少 path 参数".to_string()))?;
    let path = guard.check_allowed(raw).map_err(|e| ("forbidden", e))?;
    let Ok(meta) = std::fs::metadata(&path) else {
        return Ok(json!({ "exists": false }));
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let (fp_mtime, fp_size) = file_fingerprint(&path).unwrap_or((mtime_ms, meta.len() as i64));
    Ok(json!({
        "exists": true,
        "isFile": meta.is_file(),
        "isDir": meta.is_dir(),
        "mtimeMs": mtime_ms,
        "sizeBytes": meta.len() as i64,
        "fingerprintMtimeMs": fp_mtime,
        "fingerprintSizeBytes": fp_size,
    }))
}

fn host_fs_list_dir(guard: &PathGuard, params: &Value) -> Result<Value, (&'static str, String)> {
    let raw = params["path"]
        .as_str()
        .ok_or(("bad_params", "缺少 path 参数".to_string()))?;
    let root = guard.check_allowed(raw).map_err(|e| ("forbidden", e))?;
    if !root.is_dir() {
        return Ok(json!({ "entries": [] }));
    }
    let recursive = params["recursive"].as_bool().unwrap_or(false);
    let max_depth = params["maxDepth"]
        .as_u64()
        .unwrap_or(if recursive { MAX_DIR_DEPTH as u64 } else { 1 })
        .clamp(1, MAX_DIR_DEPTH as u64) as usize;
    let ext_filter: Option<String> = params["extension"]
        .as_str()
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_DIR_ENTRIES {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // 严禁跟随符号链接，杜绝目录环与越界逃逸
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if recursive && depth + 1 < max_depth {
                    stack.push((path.clone(), depth + 1));
                }
                if ext_filter.is_some() {
                    continue;
                }
            } else if ft.is_file() {
                if let Some(ref ext) = ext_filter {
                    let matched = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case(ext));
                    if !matched {
                        continue;
                    }
                }
            } else {
                continue;
            }

            let meta = entry.metadata().ok();
            let mtime_ms = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let size_bytes = meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);
            out.push(json!({
                "name": entry.file_name().to_string_lossy().to_string(),
                "path": display_path_string(&path),
                "isFile": ft.is_file(),
                "isDir": ft.is_dir(),
                "mtimeMs": mtime_ms,
                "sizeBytes": size_bytes,
            }));
        }
    }
    Ok(json!({ "entries": out }))
}

fn host_fs_read_file(guard: &PathGuard, params: &Value) -> Result<Value, (&'static str, String)> {
    let raw = params["path"]
        .as_str()
        .ok_or(("bad_params", "缺少 path 参数".to_string()))?;
    let path = guard.check_allowed(raw).map_err(|e| ("forbidden", e))?;
    let meta = std::fs::metadata(&path).map_err(|_| ("not_found", "文件不存在或不可读".into()))?;
    if !meta.is_file() {
        return Err(("not_found", "目标不是普通文件".into()));
    }
    let file_size = meta.len();
    let offset = params["offset"].as_u64().unwrap_or(0);
    let max_bytes = params["maxBytes"]
        .as_u64()
        .unwrap_or(16 * 1024 * 1024)
        .clamp(1, MAX_READ_FILE_BYTES);
    let encoding = params["encoding"].as_str().unwrap_or("utf8");

    if offset == 0 && file_size > max_bytes && params["allowTruncate"].as_bool() != Some(true) {
        return Err((
            "too_large",
            format!("文件大小（{file_size} 字节）超出单次读取上限（{max_bytes} 字节）"),
        ));
    }

    let mut file = File::open(&path).map_err(|err| ("io", format!("打开只读文件失败：{err}")))?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))
            .map_err(|err| ("io", format!("定位文件偏移失败：{err}")))?;
    }
    let mut buf = Vec::new();
    file.take(max_bytes)
        .read_to_end(&mut buf)
        .map_err(|err| ("io", format!("读取文件失败：{err}")))?;
    let truncated = offset.saturating_add(buf.len() as u64) < file_size;

    if encoding == "base64" {
        Ok(json!({
            "bytesBase64": base64::engine::general_purpose::STANDARD.encode(&buf),
            "sizeBytes": file_size as i64,
            "truncated": truncated,
        }))
    } else {
        Ok(json!({
            "text": String::from_utf8_lossy(&buf).into_owned(),
            "sizeBytes": file_size as i64,
            "truncated": truncated,
        }))
    }
}

fn validate_readonly_select_sql(sql: &str) -> Result<String, (&'static str, String)> {
    let trimmed = sql.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Err(("bad_params", "SQL 语句为空或过长".into()));
    }
    if trimmed.contains(';') || trimmed.contains("--") || trimmed.contains("/*") {
        return Err(("forbidden", "只读 SQL 不允许多语句或注释语法".into()));
    }
    let upper = trimmed.to_ascii_uppercase();
    if !(upper.starts_with("SELECT ") || upper.starts_with("WITH ")) {
        return Err(("forbidden", "仅允许执行只读 SELECT 查询".into()));
    }
    for forbidden in [
        "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "CREATE", "REPLACE", "VACUUM", "ATTACH",
        "DETACH", "PRAGMA", "REINDEX", "LOAD_EXTENSION",
    ] {
        if has_sql_word(&upper, forbidden) {
            return Err(("forbidden", format!("只读查询禁止使用关键字：{forbidden}")));
        }
    }
    Ok(trimmed.to_string())
}

fn has_sql_word(upper: &str, keyword: &str) -> bool {
    upper
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word == keyword)
}

fn json_to_sql_param(val: &Value) -> Result<SqlParam, (&'static str, String)> {
    match val {
        Value::Null => Ok(SqlParam::Null),
        Value::Bool(b) => Ok(SqlParam::Integer(if *b { 1 } else { 0 })),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(SqlParam::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(SqlParam::Real(f))
            } else {
                Err(("bad_params", "不支持的 SQL 数值参数".into()))
            }
        }
        Value::String(s) => Ok(SqlParam::Text(s.clone())),
        _ => Err(("bad_params", "SQL 参数只允许基础类型".into())),
    }
}

fn run_select_on_conn(
    conn: &rusqlite::Connection,
    sql: &str,
    bound: &[SqlParam],
    max_rows: usize,
) -> rusqlite::Result<Value> {
    let mut stmt = conn.prepare_cached(sql)?;
    let col_count = stmt.column_count();
    let columns: Vec<String> = (0..col_count)
        .map(|i| stmt.column_name(i).unwrap_or("").to_string())
        .collect();
    let mut rows = stmt.query(rusqlite::params_from_iter(bound.iter()))?;
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    while let Some(row) = rows.next()? {
        if out_rows.len() >= max_rows {
            break;
        }
        let mut vals = Vec::with_capacity(col_count);
        for idx in 0..col_count {
            let cell = match row.get_ref(idx)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(i) => json!(i),
                ValueRef::Real(f) => json!(f),
                ValueRef::Text(bytes) => json!(String::from_utf8_lossy(bytes).into_owned()),
                ValueRef::Blob(bytes) => json!({
                    "__bytes_b64": base64::engine::general_purpose::STANDARD.encode(bytes)
                }),
            };
            vals.push(cell);
        }
        out_rows.push(vals);
    }
    Ok(json!({ "columns": columns, "rows": out_rows }))
}

fn host_sqlite_query(
    state: &mut CollectorState,
    params: &Value,
) -> Result<Value, (&'static str, String)> {
    let raw = params["path"]
        .as_str()
        .ok_or(("bad_params", "缺少 path 参数".to_string()))?;
    let path = state.guard.check_allowed(raw).map_err(|e| ("forbidden", e))?;
    if !path.is_file() {
        return Err(("not_found", "数据库文件不存在".into()));
    }
    let sql_raw = params["sql"]
        .as_str()
        .ok_or(("bad_params", "缺少 sql 参数".to_string()))?;
    let sql = validate_readonly_select_sql(sql_raw)?;
    let max_rows = params["maxRows"]
        .as_u64()
        .unwrap_or(MAX_SQLITE_ROWS as u64)
        .clamp(1, MAX_SQLITE_ROWS as u64) as usize;

    let mut bound: Vec<SqlParam> = Vec::new();
    if let Some(arr) = params.get("params").and_then(Value::as_array) {
        for item in arr {
            bound.push(json_to_sql_param(item)?);
        }
    }

    // 在单次插件调用内复用已打开的只读连接/快照，避免分页读取同一个大库时反复重开连接或重复复制快照。
    if let Some(pos) = state.sqlite_cache.iter().position(|(p, _)| p == &path) {
        if let Ok(val) = state.sqlite_cache[pos]
            .1
            .with_conn(|conn| run_select_on_conn(conn, &sql, &bound, max_rows))
        {
            return Ok(val);
        }
        state.sqlite_cache.remove(pos);
    }

    if let Ok(handle) = ReadonlySqliteHandle::open(&path) {
        if let Ok(val) = handle.with_conn(|conn| run_select_on_conn(conn, &sql, &bound, max_rows)) {
            if state.sqlite_cache.len() >= MAX_CACHED_SQLITE_CONNS {
                state.sqlite_cache.remove(0);
            }
            state.sqlite_cache.push((path, handle));
            return Ok(val);
        }
    }

    open_readonly_with_snapshot(&path, |conn| run_select_on_conn(conn, &sql, &bound, max_rows))
        .map_err(|err| ("sqlite", err))
}
