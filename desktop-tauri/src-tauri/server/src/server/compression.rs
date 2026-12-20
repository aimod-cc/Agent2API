//! 管理面的响应压缩（gzip）。
//!
//! ── 为什么需要这一层 ────────────────────────────────────────
//! 面板是一组体量不小的静态资源（`islands/ui.js` 约 2.3 MB、`ui.css` 约 130 KB、
//! 每种语言的词典合计约 700 KB），再加上首屏的 `/api/session`（账号多时上百 KB）。
//! 这些内容都是文本，gzip 通常能压到三分之一以下；而浏览器一定会带
//! `Accept-Encoding: gzip`。不压的话，远程访问（家里宽带上行 / 手机网络）光是
//! 下载界面就要几十秒 —— 2026-11 的「打开面板一直转圈」就是这条路径。
//!
//! ── 为什么只挂在管理面 ──────────────────────────────────────
//! `/v1/*` 的对话响应是 SSE 流。对流做压缩会引入缓冲、破坏逐帧下发，收益也远
//! 不如静态资源明显。`panel_router` 不包含 `/v1/*`，所以把这个中间件挂在它上面
//! 就天然避开了流式响应；网关面（`gateway_router`）保持原样。
//!
//! ── 压缩的判定 ──────────────────────────────────────────────
//! 只处理满足全部条件的响应：
//!   · 客户端明确接受 gzip（含 `*`；`gzip;q=0` 视为不接受）；
//!   · 状态码 200（304 / 302 / 4xx 没有可压的正文，压了反而添乱）；
//!   · 没有现成的 `Content-Encoding`（避免二次压缩）；
//!   · `Content-Type` 是文本类（JSON / JS / CSS / HTML / SVG / XML …）；
//!   · 正文长度已知且落在 1 KB – 8 MB 之间 —— 太小的压了不划算，太大的
//!     （备份导出、日志下载）要么不是文本，要么会把整份内容读进内存；
//!   · 响应头没有 `Cache-Control: no-transform`。
//!
//! 正文长度用 `Body::size_hint().exact()` 取，而不是只看 `Content-Length` 头：
//! axum 的 `Json` / `Body::from(Vec)` 在进入中间件时还没有写 `Content-Length`
//! （那是 hyper 序列化响应时才补的），只看头会漏掉几乎所有接口响应。
//!
//! ── 和静态缓存的配合 ────────────────────────────────────────
//! 静态文件带 ETag 且不含 `no-store` / `private` 时，压缩结果会按 `(路径, ETag)`
//! 存入有界内存缓存（单条 ≤ 2 MB、总量 ≤ 16 MB、最多 128 条）。即使前方代理或
//! 新访问者没有命中 304，也能直接零拷贝复用已压缩的字节，避免每次请求重复占用 CPU；
//! 动态接口与入口 HTML/SW 一律不入缓存。

use axum::body::{to_bytes, Body, Bytes, HttpBody};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::{Mutex, OnceLock};

/// 小于这个长度不压：gzip 头尾与分块开销会让收益接近零。
const MIN_SIZE: usize = 1024;
/// 单份正文的压缩上限。超过它的响应（备份 / 日志下载）要么已经压过，要么不是文本。
const MAX_SIZE: usize = 8 * 1024 * 1024;
/// 静态 gzip 缓存上限：最多 128 条、单条不超过 2 MB、总计不超过 16 MB。
const MAX_CACHE_ENTRIES: usize = 128;
const MAX_CACHE_ENTRY_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHE_TOTAL_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GzipCacheKey {
    path: String,
    etag: String,
}

#[derive(Default)]
struct GzipCache {
    entries: HashMap<GzipCacheKey, Bytes>,
    order: VecDeque<GzipCacheKey>,
    total_bytes: usize,
}

impl GzipCache {
    fn get(&self, key: &GzipCacheKey) -> Option<Bytes> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: GzipCacheKey, value: Bytes) {
        if value.len() > MAX_CACHE_ENTRY_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.len());
            self.order.retain(|existing| existing != &key);
        }
        while !self.order.is_empty()
            && (self.entries.len() >= MAX_CACHE_ENTRIES
                || self.total_bytes.saturating_add(value.len()) > MAX_CACHE_TOTAL_BYTES)
        {
            if let Some(evicted_key) = self.order.pop_front() {
                if let Some(evicted) = self.entries.remove(&evicted_key) {
                    self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
                }
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(value.len());
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

fn gzip_cache() -> &'static Mutex<GzipCache> {
    static CACHE: OnceLock<Mutex<GzipCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(GzipCache::default()))
}

fn cache_key_for(path: &str, response: &Response) -> Option<GzipCacheKey> {
    let cache_control = response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if cache_control.contains("no-store") || cache_control.contains("private") {
        return None;
    }
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    Some(GzipCacheKey {
        path: path.to_string(),
        etag: etag.to_string(),
    })
}

/// 管理面的 gzip 中间件。
pub(super) async fn gzip(request: Request<Body>, next: Next) -> Response {
    // HEAD 只回响应头、没有正文；压了反而会让 Content-Length 与实际不符。
    if request.method() == axum::http::Method::HEAD {
        return next.run(request).await;
    }
    let path = request.uri().path().to_string();
    let accepts_gzip = accepts_gzip(request.headers());

    let mut response = next.run(request).await;

    if !compressible(&response) {
        return response;
    }

    // 即使这次不压（比如正文太小），也要声明表示随 Accept-Encoding 变化 ——
    // 否则中间缓存可能把未压缩的那份回给接受 gzip 的客户端，反之亦然。
    append_vary(&mut response, "Accept-Encoding");

    if !accepts_gzip {
        return response;
    }

    let size = response
        .body()
        .size_hint()
        .exact()
        .or_else(|| content_length(&response).map(|value| value as u64));
    let Some(size) = size else {
        // 长度未知 = 流式正文（SSE / 下载），一律不碰。
        return response;
    };
    if !((MIN_SIZE as u64)..=(MAX_SIZE as u64)).contains(&size) {
        return response;
    }

    let cache_key = cache_key_for(&path, &response);
    if let Some(key) = &cache_key {
        let cached = gzip_cache().lock().ok().and_then(|cache| cache.get(key));
        if let Some(compressed) = cached {
            let (mut parts, _body) = response.into_parts();
            parts
                .headers
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            parts.headers.remove(header::CONTENT_LENGTH);
            parts
                .headers
                .insert(header::CONTENT_LENGTH, length_value(compressed.len()));
            return Response::from_parts(parts, Body::from(compressed));
        }
    }

    let (mut parts, body) = response.into_parts();
    let bytes = match to_bytes(body, MAX_SIZE).await {
        Ok(bytes) => bytes,
        // 理论上走不到（长度已知且在上面卡过上限）。真出错时宁可回空正文的 500，
        // 也不能把已经消费掉的 body 当成原响应发出去。
        Err(_) => return internal_error(),
    };

    // 压缩是 CPU 活，2 MB 级的脚本在单核 NAS 上也要几十毫秒；挪到阻塞线程池，
    // 避免压住 tokio 的 IO 线程。失败时把原字节移回，不做无谓拷贝。
    let compressed = tokio::task::spawn_blocking(move || match gzip_bytes(&bytes) {
        Ok(value) => Ok(Bytes::from(value)),
        Err(_) => Err(bytes),
    })
    .await;
    let compressed = match compressed {
        Ok(Ok(value)) => value,
        Ok(Err(original)) => {
            parts.headers.remove(header::CONTENT_LENGTH);
            parts
                .headers
                .insert(header::CONTENT_LENGTH, length_value(original.len()));
            return Response::from_parts(parts, Body::from(original));
        }
        // 阻塞任务异常中止时无法取回原字节，回 500 避免输出空正文。
        Err(_) => return internal_error(),
    };

    if let Some(key) = cache_key {
        if let Ok(mut cache) = gzip_cache().lock() {
            cache.insert(key, compressed.clone());
        }
    }

    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts.headers.remove(header::CONTENT_LENGTH);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, length_value(compressed.len()));
    Response::from_parts(parts, Body::from(compressed))
}

/// 响应是否可以交给 gzip 分支（不含「客户端是否接受」这一步）。
fn compressible(response: &Response) -> bool {
    if response.status() != StatusCode::OK {
        return false;
    }
    if response.headers().contains_key(header::CONTENT_ENCODING) {
        return false;
    }
    let no_transform = response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("no-transform"));
    if no_transform {
        return false;
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    is_text_mime(content_type)
}

/// 文本类的 Content-Type 判定（只认面板实际会产出的那几档）。
fn is_text_mime(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // SSE 单独挡一道：虽然也是 text/*，但它需要逐帧下发（见模块头）。
    if mime == "text/event-stream" {
        return false;
    }
    mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json"
                | "application/manifest+json"
                | "application/javascript"
                | "application/x-javascript"
                | "application/xml"
                | "application/xhtml+xml"
                | "image/svg+xml"
        )
}

/// 解析 `Accept-Encoding`，判断客户端接不接受 gzip。
///
/// 显式的 `gzip` / `x-gzip` 优先于 `*`；`q=0` 表示明确拒绝。这里不处理
/// `identity` 或其它编码 —— 面板只产出 gzip 一种压缩形态。
fn accepts_gzip(headers: &HeaderMap) -> bool {
    let Some(value) = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let mut gzip_q: Option<f32> = None;
    let mut wildcard_q: Option<f32> = None;
    for item in value.split(',') {
        let mut parts = item.trim().split(';');
        let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        if coding.is_empty() {
            continue;
        }
        let mut q = 1.0_f32;
        for parameter in parts {
            let parameter = parameter.trim();
            if let Some(raw) = parameter.strip_prefix("q=") {
                q = raw.trim().parse().unwrap_or(0.0);
            }
        }
        match coding.as_str() {
            "gzip" | "x-gzip" => gzip_q = Some(q),
            "*" => wildcard_q = Some(q),
            _ => {}
        }
    }
    gzip_q.or(wildcard_q).unwrap_or(0.0) > 0.0
}

/// 在 `Vary` 里补一项（已有则不重复）。
fn append_vary(response: &mut Response, value: &'static str) {
    let existing = response
        .headers()
        .get(header::VARY)
        .and_then(|header| header.to_str().ok())
        .unwrap_or("");
    if existing
        .split(',')
        .any(|item| item.trim().eq_ignore_ascii_case(value))
    {
        return;
    }
    let merged = if existing.trim().is_empty() {
        value.to_string()
    } else {
        format!("{existing}, {value}")
    };
    if let Ok(header) = HeaderValue::from_str(&merged) {
        response.headers_mut().insert(header::VARY, header);
    }
}

/// 从已有的 `Content-Length` 头读长度（`size_hint` 拿不到时的兜底）。
fn content_length(response: &Response) -> Option<usize> {
    response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

fn length_value(length: usize) -> HeaderValue {
    HeaderValue::from_str(&length.to_string()).unwrap_or_else(|_| HeaderValue::from_static("0"))
}

fn gzip_bytes(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    // 6 是 gzip 的默认档：压缩比与 CPU 的折中点。再高（9）只多几个百分点，
    // 却会让 NAS / 小主机上首次加载多等一截。
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn internal_error() -> Response {
    // 这一层只负责编码，不该产生业务错误；真的走到这里说明正文长度与声明不符。
    // 用最小化的 500 兜底，避免把「已消费的 body」当成正常响应发出去。
    let body = Body::from("response compression failed");
    Response::builder()
        .status(StatusCode::INTERNAL_SERVER_ERROR)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(body)
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{middleware, Router};
    use flate2::read::GzDecoder;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tower::ServiceExt;

    #[tokio::test]
    async fn caches_static_etag_responses_and_skips_no_store() {
        let payload = "console.log('hello agent2api');\n".repeat(100);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_static = hits.clone();
        let body_static = payload.clone();
        let body_dynamic = payload.clone();

        let app = Router::new()
            .route(
                "/test-cache/app.js",
                get(move || {
                    let body = body_static.clone();
                    hits_for_static.fetch_add(1, Ordering::SeqCst);
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "text/javascript; charset=utf-8")
                            .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
                            .header(header::ETAG, "W/\"test-gzip-etag-1\"")
                            .body(Body::from(body))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/test-cache/private",
                get(move || {
                    let body = body_dynamic.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/json")
                            .header(header::CACHE_CONTROL, "no-store")
                            .header(header::ETAG, "W/\"test-gzip-nostore\"")
                            .body(Body::from(body))
                            .unwrap()
                    }
                }),
            )
            .layer(middleware::from_fn(gzip));

        let req = Request::builder()
            .uri("/test-cache/app.js")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        let resp1 = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp1.headers()[header::CONTENT_ENCODING], "gzip");
        let bytes1 = to_bytes(resp1.into_body(), MAX_SIZE).await.unwrap();

        let key = GzipCacheKey {
            path: "/test-cache/app.js".to_string(),
            etag: "W/\"test-gzip-etag-1\"".to_string(),
        };
        assert!(gzip_cache().lock().unwrap().get(&key).is_some());

        let req2 = Request::builder()
            .uri("/test-cache/app.js")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        let resp2 = app.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp2.headers()[header::CONTENT_ENCODING], "gzip");
        let bytes2 = to_bytes(resp2.into_body(), MAX_SIZE).await.unwrap();
        assert_eq!(bytes1, bytes2);

        let mut decoder = GzDecoder::new(bytes2.as_ref());
        let mut decoded = String::new();
        decoder.read_to_string(&mut decoded).unwrap();
        assert_eq!(decoded, payload);

        let dyn_req = Request::builder()
            .uri("/test-cache/private")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        let dyn_resp = app.oneshot(dyn_req).await.unwrap();
        assert_eq!(dyn_resp.headers()[header::CONTENT_ENCODING], "gzip");
        let dyn_key = GzipCacheKey {
            path: "/test-cache/private".to_string(),
            etag: "W/\"test-gzip-nostore\"".to_string(),
        };
        assert!(gzip_cache().lock().unwrap().get(&dyn_key).is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
