//! 远端 SSE / 图片按页面读取速度传输，不依赖 WebView 对局域网 HTTP 的跨域许可。
use super::{store, transport};
use bytes::Bytes;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{watch, Mutex as AsyncMutex};

const IDLE: Duration = Duration::from_secs(180);
const BLOCK: usize = 64 * 1024;
struct Body {
    response: Option<reqwest::Response>,
    pending: Bytes,
}
struct Stream {
    body: Arc<AsyncMutex<Body>>,
    cancel: watch::Sender<()>,
    touched: Instant,
}
static STREAMS: LazyLock<Mutex<HashMap<(String, String), Stream>>> =
    LazyLock::new(Default::default);
fn close(key: &(String, String)) {
    if let Ok(mut streams) = STREAMS.lock() {
        streams.remove(key);
    }
}
pub fn clear() {
    if let Ok(mut streams) = STREAMS.lock() {
        streams.clear();
    }
}

#[tauri::command]
pub async fn remote_stream_open(
    connection: String,
    id: String,
    method: String,
    path: String,
    body: Option<Value>,
    api_key: Option<String>,
    refresh: Option<bool>,
) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(&connection))?;
    if id.is_empty() || id.len() > 64 {
        return Err("无效的响应编号".into());
    }
    let url = transport::endpoint(&p.base, &path)?;
    let method: reqwest::Method = method.parse().map_err(|_| "无效的请求方法")?;
    if !matches!(
        method,
        reqwest::Method::GET
            | reqwest::Method::POST
            | reqwest::Method::PUT
            | reqwest::Method::PATCH
            | reqwest::Method::DELETE
    ) || !url.path().starts_with("/api/")
    {
        return Err("不支持的远端请求".into());
    }
    let key = (connection.clone(), id);
    let (cancel, mut stopped) = watch::channel(());
    let slot = Arc::new(AsyncMutex::new(Body {
        response: None,
        pending: Bytes::new(),
    }));
    {
        let mut all = STREAMS.lock().map_err(|_| "远端读取状态不可用")?;
        if all.len() >= 64 || all.contains_key(&key) {
            return Err("远端读取已满或编号重复".into());
        }
        all.insert(
            key.clone(),
            Stream {
                body: slot.clone(),
                cancel,
                touched: Instant::now(),
            },
        );
    }
    let opening = async {
        let mut headers = transport::headers_with_entry(
            &transport::credential(&connection, None, refresh.unwrap_or(false)).await?,
            &p.entry_path,
        )?;
        if let Some(key) = api_key {
            headers.insert("x-api-key", key.parse().map_err(|_| "无效的模型 Key")?);
        }
        store::check(Some(&connection))?;
        let mut req = transport::client()?.request(method, url).headers(headers);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req
            .send()
            .await
            .map_err(|e| transport::format_connect_error(&p.base, &e))?;
        store::check(Some(&connection))?;
        let meta = json!({"status":res.status().as_u16(), "type":res.headers().get("content-type").and_then(|v|v.to_str().ok()).unwrap_or("application/octet-stream")});
        slot.lock().await.response = Some(res);
        Ok(meta)
    };
    let result = tokio::select! { _=stopped.changed()=>Err("远端读取已取消".into()), result=tokio::time::timeout(IDLE,opening)=>result.unwrap_or_else(|_|Err("等待服务器响应超时".into())) };
    if result.is_err() {
        close(&key);
    } else {
        // 页面被销毁或不再读取时，不能永久保留上游连接。正常结束/取消会立即唤醒此任务。
        tokio::spawn(async move {
            loop {
                tokio::select! { _=stopped.changed()=>return, _=tokio::time::sleep(IDLE)=>{
                    let Ok(mut all)=STREAMS.lock() else {return};
                    if all.get(&key).is_none_or(|s| s.touched.elapsed()>=IDLE) { all.remove(&key); return; }
                } }
            }
        });
    }
    result
}

#[tauri::command]
pub async fn remote_stream_read(
    connection: String,
    id: String,
) -> Result<tauri::ipc::Response, String> {
    store::check(Some(&connection))?;
    let key = (connection, id);
    let (slot, mut stopped) = {
        let mut all = STREAMS.lock().map_err(|_| "远端读取状态不可用")?;
        let s = all.get_mut(&key).ok_or("远端连接已关闭")?;
        s.touched = Instant::now();
        (s.body.clone(), s.cancel.subscribe())
    };
    let next = async {
        let mut body = slot.lock().await;
        while body.pending.is_empty() {
            let res = body.response.as_mut().ok_or("响应尚未就绪")?;
            let Some(bytes) = res.chunk().await.map_err(|_| "读取远端响应失败")? else {
                return Ok(Vec::new());
            };
            body.pending = bytes;
        }
        let len = body.pending.len().min(BLOCK);
        Ok(body.pending.split_to(len).to_vec())
    };
    let result: Result<Vec<u8>, String> = tokio::select! { _=stopped.changed()=>Err("远端读取已取消".into()), result=tokio::time::timeout(IDLE,next)=>result.unwrap_or_else(|_|Err("读取远端响应超时".into())) };
    if !result.as_ref().is_ok_and(|v| !v.is_empty()) {
        close(&key);
    }
    store::check(Some(&key.0))?;
    result.map(tauri::ipc::Response::new)
}
#[tauri::command]
pub fn remote_stream_close(connection: String, id: String) {
    close(&(connection, id));
}
