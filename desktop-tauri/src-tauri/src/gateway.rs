//! 管理 API 的 HTTP 客户端。
//!
//! 职责：
//!   - 等待本进程后端就绪，再读取凭证并发送管理请求
//!   - 使用本机壳的独立管理会话，模型测试单独携带显式选择的 Key
//!   - 统一解包 `{ success, data }` 信封，只把 data 交给前端
//!   - 超时保护：签到、批量查询这类接口本身较慢，给足 60 秒
//!
//! 只访问 127.0.0.1 上的明文 HTTP，不需要 TLS。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

/// 网关默认端口（与 server.mjs 的默认值一致）
pub const DEFAULT_PORT: u16 = 3065;

/// 开发版（debug 构建）的默认端口。
///
/// ── 为什么开发版要另起一个 ──────────────────────────────────
/// 本机通常装着正式版并常驻 3065（开机自启 + 托盘），`tauri dev` 起的调试
/// 副本若也用 3065，bind 必然失败 —— 以前只能靠环境变量、或先退掉正式版。
/// 默认值按构建形态分岔后，`npm run tauri:dev` 直接就能与正式版并存。
///
/// 这是与 `tauri.dev.conf.json`（identifier 隔离）配套的第二道：只换端口
/// 并不够，单实例锁不隔离的话调试副本会被插件判成重复实例、直接退出
/// （见 lib.rs 的插件注册）。
///
/// release 构建（唯一的发布形态）行为不变，仍用 [`DEFAULT_PORT`]。
pub const DEV_PORT: u16 = 3066;
pub const REQUEST_TIMEOUT_MS: u64 = 60_000;

/// 本次运行实际使用的端口。
///
/// 端口在进程启动时定死（服务端 bind 之后就改不了），但「用户改了设置」这件事
/// 发生在运行期 —— 保存新端口后要重启进程才生效。这个原子量让**重启之前**的
/// 读取（界面查状态、管理 API 客户端拼 URL）拿到的仍是当前真正在监听的端口，
/// 不会因为设置里已经写上新值就指向一个没人监听的端口。
static ACTIVE_PORT: AtomicU16 = AtomicU16::new(0);

/// 端口选择优先级：环境变量 > 配置文件 > 默认值。
///
/// 环境变量优先是历史行为（1.x 起就支持用它并行跑第二实例做测试），
/// 且它只影响本次运行、不写盘，语义清晰。
///
/// **配置文件里的端口**（`desktop-settings.json` 的 `proxyPort`）是 2.0.4 新增的：
/// 端口被系统保留段挡住时，改环境变量对普通用户来说门槛太高（要改启动方式），
/// 而这条故障又只能靠换端口解决 —— 界面上的「更换端口」写的就是这个字段。
///
/// **最后一级默认值**按构建形态分岔：debug 用 [`DEV_PORT`]、release 用
/// [`DEFAULT_PORT`]（理由见 [`DEV_PORT`]）。前两级不受影响，所以开发时想
/// 回到正式端口/正式数据，照旧用环境变量覆盖即可。
pub fn proxy_port() -> u16 {
    let cached = ACTIVE_PORT.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    resolve_port()
}

/// 按优先级解析端口并缓存进 `ACTIVE_PORT`（只在首次调用时真正解析）。
fn resolve_port() -> u16 {
    let port = env_port("AGENT2API_PROXY_PORT")
        .or_else(|| env_port("WORKBUDDY_PROXY_PORT")) // 旧名兼容读（1.x 起沿用）
        .or_else(|| configured_port())
        .unwrap_or(default_port());
    ACTIVE_PORT.store(port, Ordering::Relaxed);
    port
}

/// 没有环境变量、设置里也没写时用的默认端口。
///
/// 判据取 `debug_assertions` 而不是 profile 名：与 lib.rs 里「开发态不做
/// 安装迁移 / 自启刷新」是同一个口径，两处对「什么算开发态」的说法保持一致
/// （`tauri build --debug` 也因此算开发态，符合直觉）。
fn default_port() -> u16 {
    if cfg!(debug_assertions) {
        DEV_PORT
    } else {
        DEFAULT_PORT
    }
}

/// 读设置文件里的端口；未设置 / 非法一律当未设置（回落到下一级）。
///
/// 用 `settings::load()` 而不是自己读文件：设置文件的路径与容错口径
/// （缺失、损坏、权限不足都回落默认值）只该有一处实现。
fn configured_port() -> Option<u16> {
    let port = crate::settings::load().proxy_port;
    if port > 0 {
        Some(port)
    } else {
        None
    }
}

/// 环境变量是否显式指定了端口（显式指定时界面不该再提供「更换端口」——
/// 改了设置也不会生效，只会让用户白忙一场）
pub fn port_from_env() -> Option<u16> {
    env_port("AGENT2API_PROXY_PORT").or_else(|| env_port("WORKBUDDY_PROXY_PORT"))
}

/// 读环境变量里的端口：未设置 / 非数字 / 0 一律当未设置（回落到下一级）
fn env_port(name: &str) -> Option<u16> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
}

/// 管理 API 的响应信封：`{ success, data, error }`。
/// 解析失败时保留原文，便于把上游的真实报错透给用户。
pub(crate) fn unwrap_envelope(text: &str, status: u16) -> Result<Value, String> {
    let payload: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        // 非 JSON：直接把原文当错误说明（例如反向代理返回的 HTML 错误页）
        Err(_) => {
            if (200..300).contains(&status) {
                return Err(if text.trim().is_empty() {
                    "本地代理返回了空响应".to_string()
                } else {
                    text.trim().to_string()
                });
            }
            return Err(if text.trim().is_empty() {
                format!("本地代理返回 HTTP {status}，响应内容为空")
            } else {
                text.trim().to_string()
            });
        }
    };

    let ok = (200..300).contains(&status);
    let success = payload.get("success").and_then(Value::as_bool);
    if !ok || success == Some(false) {
        let detail = payload
            .get("error")
            .or_else(|| payload.get("message"))
            .map(describe_error)
            .filter(|message| !message.trim().is_empty())
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(detail);
    }
    Ok(match payload.get("data") {
        Some(data) => data.clone(),
        None => payload,
    })
}

/// 错误字段可能是字符串，也可能是 `{ message }` / `{ error: { message } }`
fn describe_error(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    if let Some(text) = value.get("message").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = value.get("msg").and_then(Value::as_str) {
        return text.to_string();
    }
    value.to_string()
}

/// 配置目录：与后端共用 `~/.agent2api`（可用环境变量覆盖）。
///
/// 实现已随网关本体迁到独立 crate（`agent2api_server::paths::config_dir`，
/// 唯一实现），本函数保留为转发 —— 壳侧调用点不必感知 crate 边界，
/// 「壳读 key」与「服务端读写数据」仍永远指向同一个目录。
///
/// 环境变量：`AGENT2API_PROXY_HOME` 优先，旧名 `WORKBUDDY_PROXY_HOME` 兼容读
/// （1.x 的启动脚本/快捷方式里可能还留着旧名）。
pub fn config_dir() -> PathBuf {
    agent2api_server::paths::config_dir()
}

/// 指定总超时的本机直连 Client。
///
/// 本机管理请求携带凭据，必须绕过系统与环境变量代理。
///
/// ── 为什么云同步要单独放宽 ──────────────────────────────────
/// 通用 60 秒是给「管理 API 小请求」定的；云同步的上传 / 下载要打外网传几 MB，
/// 慢速云盘上 60 秒根本不够。放宽的是**这一条命令**的超时，不是全局 ——
/// 其它管理请求仍应快速失败（卡住的面板比报错更难排查）。
/// 全局复用的本机管理请求 Client（跳过系统代理，按单次请求覆盖超时）。
///
/// 避免每次调接口都重新分配连接池与 socket，让 `127.0.0.1` 的 keep-alive 连接得以持续复用。
pub(crate) fn local_client() -> Result<&'static reqwest::Client, String> {
    static SHARED_LOCAL_CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    SHARED_LOCAL_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .no_gzip()
                .build()
                .map_err(|error| format!("创建 HTTP 客户端失败: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn management_timeout(path: &str, timeout_ms: u64) -> Duration {
    match path.split('?').next() {
        Some("/api/accounts/usage") => Duration::from_secs(195),
        Some("/api/session/login/callback") => {
            Duration::from_secs(130).max(Duration::from_millis(timeout_ms))
        }
        _ => Duration::from_millis(timeout_ms),
    }
}

fn request_builder_with_timeout(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> Result<reqwest::RequestBuilder, String> {
    let url = format!("http://127.0.0.1:{}{path}", proxy_port());
    let base = local_client()?;
    let timeout = management_timeout(path, timeout_ms);
    let mut builder = match method.to_uppercase().as_str() {
        "GET" => base.get(&url),
        "POST" => base.post(&url),
        "PUT" => base.put(&url),
        "PATCH" => base.patch(&url),
        "DELETE" => base.delete(&url),
        other => return Err(format!("不支持的请求方法: {other}")),
    };
    builder = builder.timeout(timeout).header("Accept", "application/json");
    builder = crate::panel_session::attach(builder)?;
    // 与原实现一致：POST/PUT/PATCH 即使无参数也发一个空对象，
    // 后端部分路由按「有 body」判定，省略会让它们走错分支
    if let Some(payload) = body {
        builder = builder
            .header("Content-Type", "application/json")
            .body(serde_json::to_string(payload).map_err(|e| format!("请求体序列化失败: {e}"))?);
    } else if matches!(method.to_uppercase().as_str(), "POST" | "PUT" | "PATCH") {
        builder = builder
            .header("Content-Type", "application/json")
            .body("{}");
    }
    Ok(builder)
}

/// 发一次管理请求，返回解包后的 data。
///
/// 明确的管理鉴权失败只恢复本机会话并重试一次；模型 Key 错误与网络错误不重试。
pub async fn call(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    call_with_timeout(method, path, body, REQUEST_TIMEOUT_MS).await
}

pub async fn call_with_api_key(method: &str, path: &str, body: Option<&Value>, api_key: &str) -> Result<Value, String> {
    if path != "/api/models/test" {
        return Err("显式 API Key 仅用于模型测试".to_string());
    }
    // 后端默认 180 秒，允许在 10..=600 秒内由弹窗自定义；壳层额外留 15 秒缓冲避免被提前截断。
    let requested_secs = body
        .and_then(|value| value.get("timeout_secs"))
        .and_then(|raw| {
            raw.as_u64()
                .or_else(|| raw.as_i64().and_then(|v| (v >= 0).then_some(v as u64)))
                .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .unwrap_or(180)
        .clamp(10, 600);
    let model_test_timeout_ms = (requested_secs + 15) * 1000;
    crate::startup::wait().await?;
    let send = || async {
        let mut request = request_builder_with_timeout(method, path, body, model_test_timeout_ms)?.build()
            .map_err(|error| format!("构造模型测试请求失败: {error}"))?;
        let key = reqwest::header::HeaderValue::from_str(api_key)
            .map_err(|_| "API Key 包含无效的请求头字符".to_string())?;
        request.headers_mut().insert("x-api-key", key);
        let credentials = request.headers().clone();
        let response = local_client()?.execute(request).await
            .map_err(|error| describe_transport_error(&error))?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|error| format!("读取响应失败: {error}"))?;
        let payload = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
        Ok::<_, String>(RawResponse { status, text, payload, credentials })
    };
    let first = send().await?;
    if recover_management_session(&first, path)? {
        let retried = send().await?;
        return unwrap_envelope(&retried.text, retried.status);
    }
    unwrap_envelope(&first.text, first.status)
}

/// 与 [`call`] 同形，但用指定的总超时。
///
/// 只服务云同步的上传 / 下载（打外网、传几 MB，60 秒不够）。超时值由调用方
/// 给：壳命令那边是一个具名常量，不在这里写死 —— 将来若别处也需要长请求，
/// 各自声明自己的预算，比在一个全局旋钮上调大更可控。
pub async fn call_with_timeout(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> Result<Value, String> {
    call_with_retry_policy(method, path, body, timeout_ms, false).await
}

pub async fn call_without_auth_replay(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    call_with_retry_policy(method, path, body, REQUEST_TIMEOUT_MS, true).await
}

async fn call_with_retry_policy(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: u64,
    never: bool,
) -> Result<Value, String> {
    let generation = crate::panel_session::revision();
    let no_auth_replay = never || url::Url::parse(&format!("http://127.0.0.1:{}{path}", proxy_port()))
        .is_ok_and(|url| {
            let path = url.path();
            path.starts_with("/api/plugins/desktop-import/chatglm/")
                || path.starts_with("/api/plugins/desktop-launch/")
                || method.eq_ignore_ascii_case("PATCH") && path == "/api/plugins/permissions"
                || method.eq_ignore_ascii_case("POST")
                    && (path == "/api/accounts"
                        || path == "/api/accounts/refresh" || path == "/api/accounts/refresh-expiring"
                        || path == "/api/zcode/captcha"
                        || path.starts_with("/api/session/login/")
                        || path == "/api/zcode/claim-verification"
                            && body.and_then(|value| value.get("action")).and_then(Value::as_str) == Some("complete")
                        || path == "/api/accounts/checkin"
                        || path == "/api/plugins/tasks/run"
                        || path == "/api/travel-schedule/run"
                        || path.ends_with("/growth/travel") || path.ends_with("/growth/task") || path.ends_with("/growth/school")
                        || path == "/api/checkin-activity"
                        || path == "/api/checkin-activity/reset"
                        || path.ends_with("/campaigns/claim") || path.ends_with("/campaigns/redeem")
                        || path.ends_with("/onboarding/claim")
                        || path.strip_prefix("/api/accounts/").and_then(|rest| rest.strip_suffix("/zcode-claim"))
                            .is_some_and(|account| !account.is_empty() && !account.contains('/')))
        });
    crate::startup::wait().await?;
    let first = send_once_with_source(method, path, body, timeout_ms, no_auth_replay.then_some(generation)).await?;
    if no_auth_replay && crate::panel_session::revision() != generation {
        return Err("本机管理会话已变化，本次确认或请求没有自动重发；请重新读取状态".into());
    }
    let recovered = recover_management_session(&first, path)?;
    if recovered && no_auth_replay {
        return Err("本机管理会话已变化，本次确认或请求没有自动重发；请重新读取状态".into());
    }
    if recovered {
        let retried = send_once(method, path, body, timeout_ms).await?;
        return unwrap_envelope(&retried.text, retried.status);
    }
    unwrap_envelope(&first.text, first.status)
}

/// 一次请求的原始结果（保留文本与解析值，供鉴权判定与信封解包共用）。
struct RawResponse {
    status: u16,
    text: String,
    payload: Value,
    credentials: reqwest::header::HeaderMap,
}

fn recover_management_session(response: &RawResponse, path: &str) -> Result<bool, String> {
    if response.status != 401 || !path.starts_with("/api/") {
        return Ok(false);
    }
    let kind = response.payload.pointer("/error/type").and_then(Value::as_str);
    let management_failure = kind == Some("panel_login_required")
        || (kind == Some("invalid_api_key") && !response.credentials.contains_key("x-api-key"));
    if !management_failure {
        return Ok(false);
    }
    crate::panel_session::recover_rejected(&response.credentials)
}

async fn send_once(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> Result<RawResponse, String> {
    send_once_with_source(method, path, body, timeout_ms, None).await
}

async fn send_once_with_source(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: u64,
    generation: Option<u64>,
) -> Result<RawResponse, String> {
    let request = request_builder_with_timeout(method, path, body, timeout_ms)?.build()
        .map_err(|error| format!("构造管理请求失败: {error}"))?;
    if generation.is_some_and(|generation| crate::panel_session::revision() != generation) {
        return Err("本机管理会话已变化，本次确认或请求没有自动重发；请重新读取状态".into());
    }
    let credentials = request.headers().clone();
    let response = local_client()?
        .execute(request)
        .await
        .map_err(|error| describe_transport_error(&error))?;
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(|error| format!("读取响应失败: {error}"))?;
    let payload = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    Ok(RawResponse {
        status,
        text,
        payload,
        credentials,
    })
}

/// 取原始文本（导出日志用；call 会按 JSON 解析，不适合）。
/// 管理会话被拒时同样最多恢复并重试一次。
pub async fn call_text(method: &str, path: &str) -> Result<String, String> {
    crate::startup::wait().await?;
    let first = send_once(method, path, None, REQUEST_TIMEOUT_MS).await?;
    if recover_management_session(&first, path)? {
        let retried = send_once(method, path, None, REQUEST_TIMEOUT_MS).await?;
        return checked_text(retried);
    }
    checked_text(first)
}

fn checked_text(response: RawResponse) -> Result<String, String> {
    if !(200..300).contains(&response.status) {
        return match unwrap_envelope(&response.text, response.status) {
            Err(message) => Err(message),
            Ok(_) => Err(format!("HTTP {}", response.status)),
        };
    }
    Ok(response.text)
}

fn describe_transport_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        // 「连接超时」这个说法会让人以为网关没起来。实际发生时请求往往已经
        // 送达、后端还在跑（长操作），只是壳不再等它 —— 文案要说清这一点，
        // 否则用户会重复点一遍，把同一个慢操作叠第二次。
        "等待本地代理响应超时（网关可能仍在处理，请稍后查看结果）".to_string()
    } else {
        format!("无法连接本地代理（127.0.0.1:{}）: {error}", proxy_port())
    }
}
