use super::store::{self, Credential};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue},
    Client, Method, Response,
};
use serde_json::{json, Value};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

pub(super) fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .gzip(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}
pub(super) fn endpoint(base: &str, path: &str) -> Result<url::Url, String> {
    if !path.starts_with("/api/") && path != "/health" {
        return Err("不支持的服务器请求路径".into());
    }
    let url = url::Url::parse(&format!("{base}{path}")).map_err(|e| e.to_string())?;
    if !(url.path().starts_with("/api/") || url.path() == "/health") {
        return Err("不支持的服务器请求路径".into());
    }
    if url.path().starts_with("/api/plugins/desktop-")
        || url.path().contains("/import-desktop")
        || matches!(url.path(), "/api/backup/export" | "/api/backup/import")
    {
        return Err("此操作仅适用于本机网关".into());
    }
    Ok(url)
}
async fn send(
    base: &str,
    path: &str,
    method: Method,
    headers: HeaderMap,
    body: Option<&Value>,
    timeout: u64,
) -> Result<Response, String> {
    let mut req = client()?
        .request(method, endpoint(base, path)?)
        .headers(headers)
        .header("accept", "application/json")
        .timeout(Duration::from_secs(timeout));
    if let Some(body) = body {
        req = req.json(body);
    }
    req.send().await.map_err(|e| {
        if e.is_timeout() {
            format!("等待服务器 {base} 响应超时")
        } else {
            format!("无法连接服务器 {base}，请检查网络、端口或 HTTPS 证书。")
        }
    })
}
pub(super) fn headers(c: &Credential) -> Result<HeaderMap, String> {
    let mut h = HeaderMap::new();
    let (key, value) = if !c.key.is_empty() {
        ("x-api-key", &c.key)
    } else {
        ("x-panel-token", &c.access)
    };
    h.insert(
        HeaderName::from_static(key),
        HeaderValue::from_str(value).map_err(|_| "登录凭证格式错误")?,
    );
    Ok(h)
}
pub(super) async fn json_body(mut response: Response) -> Result<Value, String> {
    let status = response.status();
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取服务器响应失败")? {
        if buf.len() + chunk.len() > 512 * 1024 {
            return Err("服务器登录或探测响应过大".into());
        }
        buf.extend_from_slice(&chunk);
    }
    let v: Value = serde_json::from_slice(&buf)
        .map_err(|_| format!("服务器未返回 Agent2API 数据（HTTP {status}）"))?;
    if !status.is_success() || v["success"] == false {
        return Err(v
            .pointer("/error/message")
            .or(v.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("HTTP {status}")));
    }
    Ok(v.get("data").cloned().unwrap_or(v))
}
pub async fn challenge(connection: Option<&str>) -> Result<Value, String> {
    let (p, _, _) = store::current(connection)?;
    let value = json_body(
        send(
            &p.base,
            "/api/panel/captcha",
            Method::GET,
            HeaderMap::new(),
            None,
            10,
        )
        .await?,
    )
    .await?;
    store::check(connection)?;
    Ok(value)
}
pub async fn probe(raw: &str) -> Result<Value, String> {
    let base = store::normalize(raw)?;
    let started = Instant::now();
    let health =
        json_body(send(&base, "/health", Method::GET, HeaderMap::new(), None, 5).await?).await?;
    let latency = started.elapsed().as_millis().max(1) as u64;
    let panel = json_body(
        send(
            &base,
            "/api/panel/status",
            Method::GET,
            HeaderMap::new(),
            None,
            5,
        )
        .await?,
    )
    .await?;
    if !health["status"].is_string() || !panel["registered"].is_boolean() {
        return Err("该地址不是兼容的 Agent2API 服务器".into());
    }
    Ok(json!({"latencyMs":latency,"version":health.get("version"),"panel":panel,"base":base}))
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn tokens(data: &Value, label: &str) -> Result<Credential, String> {
    let token = |name: &str| {
        data[name]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or("服务器未返回登录令牌")
    };
    Ok(Credential {
        label: label.into(),
        access: token("accessToken")?,
        refresh: token("refreshToken")?,
        expires_at: now() + data["expiresIn"].as_i64().unwrap_or(7200).clamp(1, 86400) * 1000,
        key: String::new(),
    })
}
static AUTH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn save(conn: &str, id: &str, c: Option<Credential>) -> Result<(), String> {
    store::change(|s| {
        s.check(Some(conn))?;
        s.credential(id, c)
    })
}
async fn token_request(base: &str, path: &str, body: &Value) -> Result<Value, String> {
    let mut h = HeaderMap::new();
    h.insert("x-panel-auth-mode", HeaderValue::from_static("body"));
    json_body(send(base, path, Method::POST, h, Some(body), 25).await?).await
}
pub async fn login(conn: &str, kind: &str, input: &Value) -> Result<(), String> {
    let _guard = AUTH.lock().await;
    let (p, _, _) = store::current(Some(conn))?;
    let c = match kind {
        "key" => {
            let key = input["key"].as_str().unwrap_or("").trim();
            if key.is_empty() {
                return Err("请输入网关 API Key".into());
            }
            let c = Credential {
                key: key.into(),
                label: format!(
                    "••••{}",
                    key.chars()
                        .rev()
                        .take(4.min(key.len() / 2))
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>()
                ),
                ..Default::default()
            };
            // 健康检查和公开模型清单不验证管理权限。必须实际调用受保护的管理接口。
            json_body(send(&p.base, "/api/cors", Method::GET, headers(&c)?, None, 12).await?)
                .await?;
            c
        }
        "login" | "setup" => {
            let username = input["username"].as_str().unwrap_or("").trim();
            let body = json!({"username":username,"password":input["password"],"captcha":input["captcha"]});
            tokens(
                &token_request(&p.base, &format!("/api/panel/{kind}?auth-mode=body"), &body)
                    .await?,
                username,
            )?
        }
        "exchange" => tokens(
            &token_request(
                &p.base,
                "/api/panel/oauth/exchange?auth-mode=body",
                &json!({"ticket":input["ticket"]}),
            )
            .await?,
            input["label"].as_str().unwrap_or("OAuth"),
        )?,
        _ => return Err("未知登录方式".into()),
    };
    save(conn, &p.id, Some(c))
}
pub async fn oauth(conn: &str, input: &Value, poll: bool) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(conn))?;
    let v = if poll {
        let state =
            url::form_urlencoded::byte_serialize(input["state"].as_str().unwrap_or("").as_bytes())
                .collect::<String>();
        json_body(
            send(
                &p.base,
                &format!("/api/panel/oauth/poll?state={state}"),
                Method::GET,
                HeaderMap::new(),
                None,
                12,
            )
            .await?,
        )
        .await?
    } else {
        token_request(
            &p.base,
            "/api/panel/oauth/start-url",
            &json!({"origin":p.base,"provider":input["provider"]}),
        )
        .await?
    };
    store::check(Some(conn))?;
    Ok(v)
}
pub async fn logout(conn: &str) -> Result<(), String> {
    let _guard = AUTH.lock().await;
    let (p, _, c) = store::current(Some(conn))?;
    save(conn, &p.id, None)?;
    if let Some(c) = c.filter(|c| !c.refresh.is_empty()) {
        let mut h = headers(&c)?;
        h.insert(
            "x-panel-refresh",
            HeaderValue::from_str(&c.refresh).map_err(|_| "登录凭证格式错误")?,
        );
        let _ = send(
            &p.base,
            "/api/panel/logout",
            Method::POST,
            h,
            Some(&json!({})),
            5,
        )
        .await;
    }
    Ok(())
}
pub(super) async fn credential(
    conn: &str,
    rejected: Option<&str>,
    force: bool,
) -> Result<Credential, String> {
    let _guard = AUTH.lock().await;
    let (p, _, c) = store::current(Some(conn))?;
    let c = c.ok_or("需要登录远端服务器")?;
    if !c.key.is_empty()
        || rejected.is_some_and(|s| s != c.access)
        || (!force && now() + 60_000 < c.expires_at)
    {
        return Ok(c);
    }
    let mut h = HeaderMap::new();
    h.insert("x-panel-auth-mode", HeaderValue::from_static("body"));
    h.insert(
        "x-panel-refresh",
        HeaderValue::from_str(&c.refresh).map_err(|_| "登录凭证格式错误")?,
    );
    let res = send(
        &p.base,
        "/api/panel/refresh?auth-mode=body",
        Method::POST,
        h,
        Some(&json!({})),
        15,
    )
    .await?;
    if res.status().as_u16() == 401 {
        save(conn, &p.id, None)?;
        return Err("远端登录已过期，请重新登录".into());
    }
    let renewed = tokens(&json_body(res).await?, &c.label)?;
    save(conn, &p.id, Some(renewed.clone()))?;
    Ok(renewed)
}
pub async fn direct(conn: &str, base: &str, force: bool) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(conn))?;
    if base != p.base {
        return Err("服务器地址已变化".into());
    }
    let h = headers(&credential(conn, None, force).await?)?;
    Ok(Value::Object(
        h.iter()
            .map(|(k, v)| (k.to_string(), json!(v.to_str().unwrap_or(""))))
            .collect(),
    ))
}
pub(super) async fn desktop_launch_call(
    conn: &str,
    path: &str,
    body: &Value,
    timeout_secs: u64,
) -> Result<Value, String> {
    if !matches!(
        path,
        "/api/plugins/desktop-launch/remote-spec"
            | "/api/plugins/desktop-launch/remote-check"
            | "/api/plugins/desktop-launch/remote-prepare"
    ) {
        return Err("不支持的远端本机切号请求路径".into());
    }
    let (p, _, _) = store::current(Some(conn))?;
    let url = url::Url::parse(&format!("{}{path}", p.base)).map_err(|e| e.to_string())?;
    let mut c = credential(conn, None, false).await?;
    for attempt in 0..2 {
        store::check(Some(conn))?;
        let mut h = headers(&c)?;
        h.insert(
            "x-agent2api-desktop-client",
            HeaderValue::from_static("windows"),
        );
        let res = client()?
            .request(Method::POST, url.clone())
            .headers(h)
            .header("accept", "application/json")
            .json(body)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    format!("等待服务器 {} 响应超时", p.base)
                } else {
                    format!("无法连接服务器 {}，请检查网络、端口或 HTTPS 证书。", p.base)
                }
            })?;
        let status = res.status().as_u16();
        let raw = res.text().await.map_err(|_| "读取服务器响应失败")?;
        store::check(Some(conn))?;
        if (status == 401 || status == 403) && attempt == 0 && c.key.is_empty() {
            let data: Value = serde_json::from_str(&raw).unwrap_or_default();
            let rejected = ["/error/type", "/error/code"].iter().any(|ptr| {
                matches!(
                    data.pointer(ptr).and_then(Value::as_str),
                    Some("panel_login_required" | "invalid_api_key" | "management_access_denied")
                )
            });
            if rejected {
                c = credential(conn, Some(&c.access), true).await?;
                continue;
            }
        }
        return crate::gateway::unwrap_envelope(&raw, status);
    }
    Err("远端登录已过期，请重新登录".into())
}

pub async fn request(
    conn: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    model_key: Option<&str>,
    text: bool,
) -> Result<Value, String> {
    let (p, _, _) = store::current(Some(conn))?;
    let url = endpoint(&p.base, path)?;
    let method = Method::from_bytes(method.as_bytes()).map_err(|_| "无效的请求方式")?;
    let mut c = credential(conn, None, false).await?;
    for attempt in 0..2 {
        store::check(Some(conn))?;
        let mut h = headers(&c)?;
        if let Some(key) = model_key {
            if path != "/api/models/test" {
                return Err("此处不能指定模型 Key".into());
            }
            h.insert(
                "x-api-key",
                HeaderValue::from_str(key).map_err(|_| "无效的模型 Key")?,
            );
        }
        let empty = json!({});
        let data = body.or_else(|| {
            matches!(method, Method::POST | Method::PUT | Method::PATCH).then_some(&empty)
        });
        let res = send(
            &p.base,
            path,
            method.clone(),
            h,
            data,
            if url.path() == "/api/accounts/usage" {
                195
            } else {
                60
            },
        )
        .await?;
        let status = res.status().as_u16();
        let raw = res.text().await.map_err(|_| "读取服务器响应失败")?;
        store::check(Some(conn))?;
        if status == 401 || status == 403 {
            let data: Value = serde_json::from_str(&raw).unwrap_or_default();
            let rejected = ["/error/type", "/error/code"].iter().any(|p| {
                matches!(
                    data.pointer(p).and_then(Value::as_str),
                    Some("panel_login_required" | "invalid_api_key" | "management_access_denied")
                )
            });
            if rejected && model_key.is_none() {
                if !c.key.is_empty() {
                    let _guard = AUTH.lock().await;
                    if store::current(Some(conn))?
                        .2
                        .is_some_and(|now| now.key == c.key)
                    {
                        save(conn, &p.id, None)?;
                    }
                } else if attempt == 0 {
                    c = credential(conn, Some(&c.access), true).await?;
                    if method == Method::GET {
                        continue;
                    }
                }
            }
        }
        if text && (200..300).contains(&status) {
            return Ok(Value::String(raw));
        }
        return crate::gateway::unwrap_envelope(&raw, status);
    }
    Err("远端登录已过期，请重新登录".into())
}
