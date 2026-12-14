//! Bun 子进程传输桥（v2 免费档的**传输栈门**）。
//!
//! ── 为什么必须用真 Bun ───────────────────────────────────────
//! 免费档按 TLS/HTTP 栈判定流量：同一出口、同一新 mint session、字节级相同的
//! 请求，Bun（BoringSSL + HTTP/2）200，而 httpx/reqwest（OpenSSL/rustls +
//! HTTP/1.1）同形 429。**换 IP 对这条无解**，所以免费档的每一跳都交给 Bun。
//!
//! 本模块复用软件托管的 Bun（`plugin_host::script::bun::ensure()`，按需下载、
//! SHA-256 校验、版本探测），但**不走脚本插件宿主**：宿主的 fetch 实际由 Rust
//! reqwest 执行（`host/fetch.mjs` 的 RPC），拿不到 Bun 的 ClientHello 指纹。
//! 这里每次上游试探起一个**短命子进程**跑 `assets/zen_forward.ts`，契约照抄
//! `proxy_opencode/zen_bun/forward.ts`：
//!
//!   - argv[1]：请求路径后缀（如 `/chat/completions`）
//!   - stdin：请求体字节
//!   - stdout：响应体字节（逐段透传）
//!   - stderr：一行 `META {"status":N,"headers":{...},"error":"..."}`
//!   - 退出码：0 = 观测到状态码（含 4xx/5xx）；1 = 传输失败（status 0）
//!
//! ── 超时（与转发层同一口径）──────────────────────────────────
//!   - TTFB：只约束响应头；超时即 kill 子进程，调用方按「桶传输失败」处理；
//!   - 总预算：commit 前兜底；commit 后不设总超时，由转发层的流空闲守卫收尾；
//!   - 客户端断开 → 流被 drop → 子进程随 `kill_on_drop` 终止（等价上游取消）。
//!
//! ── 安全 ────────────────────────────────────────────────────
//! 子进程环境**清掉宿主的代理变量**（HTTP_PROXY/HTTPS_PROXY/ALL_PROXY/NO_PROXY
//! 的大小写变体），只放当次桶的 `HTTPS_PROXY`（凭据在 URL，绝不落日志）；
//! 脚本内容每次启动按资产校验，磁盘副本只写不读回敏感信息。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use bytes::Bytes;
use futures::Stream;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio_util::io::ReaderStream;

use super::wire;

/// 桥脚本资产（与 `forward.ts` 契约一致）
pub const FORWARD_SCRIPT: &str = include_str!("assets/zen_forward.ts");

/// 响应头里需要回传给网关做判断的字段（与脚本一致）
pub const ECHO_HEADERS: [&str; 3] = ["content-type", "retry-after", "x-request-id"];

/// 宿主代理变量名（大小写变体都清，见模块头「安全」）
const PROXY_ENV_VARS: [&str; 10] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "PROXY",
    "proxy",
];

/// 一次上游试探的输入。
pub struct BunRequest<'a> {
    /// 上游基址（如 `https://opencode.ai/inference/v1`，不带尾斜杠）
    pub base_url: &'a str,
    /// 路径后缀（如 `/chat/completions`）
    pub path: &'a str,
    /// 出站头（同名覆盖由调用方保证；本模块不追加任何头）
    pub headers: Vec<(String, String)>,
    /// 请求体字节
    pub body: Vec<u8>,
    /// 桶出口的完整代理 URL（`http://user:pass@host:port`）；`None` = 直连
    pub proxy: Option<String>,
    /// 整次 fetch 的总预算（毫秒）
    pub timeout_ms: u64,
    /// 只约束响应头的 TTFB 预算（毫秒，0 = 不限）
    pub ttfb_ms: u64,
}

/// 子进程已应答、响应体流式交出的结果。
pub struct BunResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub retry_after: Option<String>,
    pub request_id: Option<String>,
    /// 响应体字节流；drop 它即终止子进程（上游取消）
    pub stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
}

/// 发一次上游试探。返回错误 = 传输失败（status 0），调用方不得把它当 429。
pub async fn send(request: BunRequest<'_>) -> Result<BunResponse, String> {
    let bun = crate::server::core::plugin_host::script::bun::ensure()
        .await
        .map_err(|error| format!("Bun 运行时不可用（传输栈门要求 Bun）：{error}"))?;
    let script = ensure_script()?;
    let mut command = Command::new(&bun);
    command
        .arg(&script)
        .arg(request.path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in PROXY_ENV_VARS {
        command.env_remove(name);
    }
    command
        .env("ZEN_UPSTREAM_BASE", request.base_url.trim_end_matches('/'))
        .env("ZEN_BUN_HEADERS", headers_json(&request.headers)?)
        .env("ZEN_BUN_TIMEOUT_MS", request.timeout_ms.max(1).to_string())
        .env("ZEN_BUN_TTFB_MS", request.ttfb_ms.to_string());
    if let Some(proxy) = request.proxy.as_deref().filter(|text| !text.trim().is_empty()) {
        command.env("HTTPS_PROXY", proxy);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Bun 子进程启动失败：{error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let body = request.body;
        tokio::spawn(async move {
            // 写失败（子进程提前退出）不影响后续：stderr/stdout 会给出真实原因
            let _ = stdin.write_all(&body).await;
            let _ = stdin.shutdown().await;
        });
    }
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Bun 子进程缺少 stderr 管道".to_string())?;
    let mut lines = BufReader::new(stderr).lines();
    // TTFB 等待 META：比脚本内的 TTFB 多 5s 余量（脚本 kill 与进程调度）
    let wait = if request.ttfb_ms > 0 {
        Duration::from_millis(request.ttfb_ms.saturating_add(5_000))
    } else {
        Duration::from_millis(request.timeout_ms.saturating_add(5_000).max(1))
    };
    let line = match tokio::time::timeout(wait, lines.next_line()).await {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => {
            let _ = child.kill().await;
            return Err("Bun 子进程未应答即退出（无 META）".to_string());
        }
        Ok(Err(error)) => {
            let _ = child.kill().await;
            return Err(format!("读取 Bun 子进程 stderr 失败：{error}"));
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(format!("Bun 上游响应头超时（{}ms）", wait.as_millis()));
        }
    };
    let meta = parse_meta(&line)?;
    if meta.status == 0 {
        let _ = child.kill().await;
        return Err(if meta.error.is_empty() {
            "Bun 传输失败（status 0）".to_string()
        } else {
            format!("Bun 传输失败：{}", meta.error)
        });
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Bun 子进程缺少 stdout 管道".to_string())?;
    Ok(BunResponse {
        status: meta.status,
        content_type: meta.content_type,
        retry_after: meta.retry_after,
        request_id: meta.request_id,
        stream: response_stream(stdout, child),
    })
}

/// 把 stdout 包成流，并**持有子进程**：drop 流 → drop Child → kill_on_drop。
struct ChildStream {
    child: Option<tokio::process::Child>,
    inner: ReaderStream<tokio::process::ChildStdout>,
}

impl Stream for ChildStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let inner = &mut self.as_mut().get_mut().inner;
        std::pin::Pin::new(inner).poll_next(cx)
    }
}

impl Drop for ChildStream {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

fn response_stream(
    stdout: tokio::process::ChildStdout,
    child: tokio::process::Child,
) -> Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin> {
    Box::new(ChildStream {
        child: Some(child),
        inner: ReaderStream::new(stdout),
    })
}

/// META 行的解析结果（纯数据，供单测直接断言）
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub status: u16,
    pub content_type: Option<String>,
    pub retry_after: Option<String>,
    pub request_id: Option<String>,
    pub error: String,
}

/// 解析 `META {json}` 行。坏行一律报错（宁可当作传输失败，也不猜状态码）。
pub fn parse_meta(line: &str) -> Result<Meta, String> {
    let Some(raw) = line.trim().strip_prefix("META ") else {
        return Err(format!("Bun 子进程 stderr 首行不是 META：{}", truncate(line)));
    };
    let value: Value =
        serde_json::from_str(raw).map_err(|error| format!("META JSON 解析失败：{error}"))?;
    let status = value
        .get("status")
        .and_then(Value::as_u64)
        .ok_or_else(|| "META 缺少数字 status".to_string())?;
    let header = |name: &str| {
        value
            .get("headers")
            .and_then(|headers| headers.get(name))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok(Meta {
        status: u16::try_from(status).unwrap_or(0),
        content_type: header("content-type"),
        retry_after: header("retry-after"),
        request_id: header("x-request-id"),
        error: value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

/// 出站头 → `ZEN_BUN_HEADERS` 的 JSON（按名排序，字节稳定便于对照与日志）。
///
/// 同名（ASCII 不区分大小写）后者覆盖前者；hop-by-hop 头由脚本再过滤一层。
pub fn headers_json(headers: &[(String, String)]) -> Result<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        map.insert(name.to_ascii_lowercase(), value.clone());
    }
    serde_json::to_string(&map).map_err(|error| format!("请求头序列化失败：{error}"))
}

/// 免费档固定基址的便捷封装：v2 车道的上游路径。
pub fn free_tier_base() -> &'static str {
    super::FREE_TIER_BASE_URL
}

/// 当前 UA（与 `wire` 同一处生成，避免两处各写一份）
pub fn user_agent() -> String {
    wire::user_agent(&wire::resolved_client_version())
}

fn truncate(text: &str) -> String {
    text.chars().take(120).collect()
}

/// 脚本落盘位置（与托管 Bun 同根；内容按资产覆盖写，幂等）
fn script_path() -> PathBuf {
    crate::server::config::config_dir()
        .join("zen-free")
        .join("zen_forward.ts")
}

/// 确保桥脚本在盘上是当前版本；返回路径。
pub fn ensure_script() -> Result<PathBuf, String> {
    let path = script_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 zen-free 目录失败：{error}"))?;
    }
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(FORWARD_SCRIPT) {
        write_atomic(&path, FORWARD_SCRIPT.as_bytes())
            .map_err(|error| format!("写入 Bun 桥脚本失败：{error}"))?;
    }
    Ok(path)
}

/// 原子写：同目录临时文件 + rename（Windows 上 rename 覆盖需先删目标）
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("ts.tmp");
    std::fs::write(&tmp, bytes)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)
}

/// 从一个已完成 Child 里取退出报告（供排障日志）
pub fn exit_hint(status: Option<std::process::ExitStatus>) -> String {
    match status {
        Some(status) if status.success() => "exit 0".to_string(),
        Some(status) => format!("exit {status}"),
        None => "no exit status".to_string(),
    }
}

/// 便捷：把流整体读成字节（非流式聚合路径用；生产不走它，避免双份内存）
pub async fn collect(
    mut stream: Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin>,
) -> Result<Vec<u8>, String> {
    use futures::StreamExt;
    let mut buffer = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("读取 Bun 响应体失败：{error}"))?;
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meta_with_headers() {
        let meta = parse_meta(
            r#"META {"status":200,"headers":{"content-type":"text/event-stream","x-request-id":"req_1"}}"#,
        )
        .unwrap();
        assert_eq!(meta.status, 200);
        assert_eq!(meta.content_type.as_deref(), Some("text/event-stream"));
        assert_eq!(meta.request_id.as_deref(), Some("req_1"));
        assert!(meta.retry_after.is_none());
        assert!(meta.error.is_empty());
    }

    #[test]
    fn parses_meta_error_status_zero() {
        let meta = parse_meta(r#"META {"status":0,"error":"TtfbTimeout: headers"}"#).unwrap();
        assert_eq!(meta.status, 0);
        assert_eq!(meta.error, "TtfbTimeout: headers");
    }

    #[test]
    fn rejects_non_meta_and_bad_json() {
        assert!(parse_meta("hello world").is_err());
        assert!(parse_meta("META {not json}").is_err());
        assert!(parse_meta(r#"META {"headers":{}}"#).is_err());
    }

    #[test]
    fn headers_json_is_lowercase_sorted_and_last_wins() {
        let json = headers_json(&[
            ("X-Opencode-Session".to_string(), "a".to_string()),
            ("User-Agent".to_string(), "u1".to_string()),
            ("user-agent".to_string(), "u2".to_string()),
            ("".to_string(), "skip".to_string()),
        ])
        .unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["user-agent"], "u2");
        assert_eq!(value["x-opencode-session"], "a");
        assert!(value.get("").is_none());
        // 字典序：user-agent 在 x-opencode-session 之前
        let first = json.find("user-agent").unwrap();
        let second = json.find("x-opencode-session").unwrap();
        assert!(first < second);
    }

    #[test]
    fn script_asset_is_the_forward_contract() {
        assert!(FORWARD_SCRIPT.contains("ZEN_UPSTREAM_BASE"));
        assert!(FORWARD_SCRIPT.contains("ZEN_BUN_HEADERS"));
        assert!(FORWARD_SCRIPT.contains("META "));
        assert!(FORWARD_SCRIPT.contains("HTTPS_PROXY"));
        assert!(FORWARD_SCRIPT.contains("ZEN_BUN_TTFB_MS"));
    }

    #[test]
    fn user_agent_matches_wire() {
        assert_eq!(user_agent(), wire::user_agent(&wire::resolved_client_version()));
    }

    #[test]
    fn proxy_env_list_covers_case_variants() {
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "ALL_PROXY"] {
            assert!(PROXY_ENV_VARS.contains(&name), "missing {name}");
        }
    }
}
