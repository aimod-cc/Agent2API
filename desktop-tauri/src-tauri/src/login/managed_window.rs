use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use std::time::Duration;

use serde_json::json;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use super::{login_is_current_for, login_window_label, DynamicNavigation, LoginTarget};
use crate::login_profile::LoginProfile;

async fn submit_managed_callback(
    target: &LoginTarget,
    revision: u64,
    flow: &str,
    interaction: &str,
    callback_url: &str,
    seen: &Arc<AtomicBool>,
) {
    if !target.check_session(revision) {
        return;
    }
    let body = json!({
        "state": flow,
        "interaction": interaction,
        "inputs": { "callbackUrl": callback_url },
        "captcha": serde_json::Value::Null,
    });
    match target
        .call_without_auth_replay("POST", "/api/session/login/interaction", Some(&body))
        .await
    {
        Ok(reply) if reply["retryable"] == true && reply["accepted"] != true => {
            seen.store(false, Ordering::SeqCst);
            eprintln!("[login] 托管登录回调未被接受，等待重新授权");
        }
        Ok(_) => eprintln!("[login] 已拦截托管登录回调并提交给远端网关"),
        Err(_) => eprintln!("[login] 提交托管登录回调失败，请查看登录进度提示"),
    }
}

#[tauri::command]
pub async fn open_managed_login(
    app: AppHandle,
    flow: String,
    interaction: String,
    connection: Option<String>,
) -> Result<(), String> {
    let target = LoginTarget::current(connection.as_deref())?;
    if flow.is_empty() || interaction.is_empty() || flow.len() > 256 || interaction.len() > 256
        || !interaction.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        || !login_is_current_for(&app, &flow, &target) { return Err("登录步骤已失效".into()); }
    let revision = target.session_revision();
    let path = format!("/api/session/login/interaction?state={}", url::form_urlencoded::byte_serialize(flow.as_bytes()).collect::<String>());
    let result = target.call_without_auth_replay("GET", &path, None).await?;
    let step = &result["interaction"];
    if !login_is_current_for(&app, &flow, &target) || !target.check_session(revision)
        || step["type"] != "managed" || step["flow"] != flow || step["id"] != interaction
        || step["status"] != "ready" || step["browser"]["browserMode"] != "embedded"
        || step["remainingMs"].as_u64().unwrap_or(0) == 0 { return Err("登录步骤已失效".into()); }
    let manual_callback = step["browser"]["manualCallback"].as_bool().unwrap_or(false);
    let provider = step["provider"].as_str().ok_or("登录提供商无效")?;
    let raw = step["browser"]["url"].as_str().ok_or("登录地址无效")?;
    let auth = url::Url::parse(raw).map_err(|_| "登录地址无效")?;
    if auth.scheme() != "https" || !auth.username().is_empty() || auth.password().is_some() { return Err("登录地址无效".into()); }
    let hosts: Vec<&str> = match provider {
        "trae" => vec![
            "trae.cn",
            "trae.com.cn",
            "trae.ai",
            "marscode.cn",
            "marscode.com",
            "doubao.com",
            "bytedance.com",
            "byteimg.com",
            "bytetos.com",
            "bytegoofy.com",
            "byted-static.com",
            "bytescm.com",
            "bytecdn.cn",
            "bdurl.net",
            "ibytedapm.com",
            "zijieapi.com",
            "snssdk.com",
            "toutiao.com",
            "pstatp.com",
            "yhgfb-cn-static.com",
            "volces.com",
            "volcengine.com",
            "volccdn.com",
            "feishu.cn",
            "larksuite.com",
            "larkoffice.com",
            "douyin.com",
            "iesdouyin.com",
            "juejin.cn",
            "github.com",
            "accounts.google.com",
            "google.com",
            "apple.com",
            "open.weixin.qq.com",
            "weixin.qq.com",
            "qq.com",
            "gtimg.com",
        ],
        "kiro" => vec!["kiro.dev", "amazonaws.com", "awsapps.com", "amazon.com", "aws.amazon.com", "signin.aws", "accounts.google.com", "github.com"],
        "autoclaw-intl" => vec![
            "accounts.google.com",
            "google.com",
            "gstatic.com",
            "googleusercontent.com",
            "accounts.youtube.com",
            "z.ai",
            "bigmodel.cn",
            "zhipuai.cn",
            "chatglm.cn",
            "autoglm.ai",
            "aliyun.com",
            "alicdn.com",
            "aliyuncs.com",
            "github.com",
            "apple.com",
        ],
        "catpaw" => vec!["catpaw.meituan.com", "meituan.com", "sankuai.com", "nocode.cn", "dianping.com"],
        _ => return Err("此提供商未接通托管内嵌窗口".into()),
    };
    let mut policy = DynamicNavigation::new(provider, &auth, &json!({"allowedHosts":hosts}))?;
    if provider == "kiro" {
        if let Some(target) = policy.callbacks.first().cloned() {
            for path in ["/signin/callback", "/oauth/callback"] {
                let mut target = target.clone(); target.set_path(path); target.set_query(None); policy.callbacks.push(target);
            }
        }
    }
    if !policy.allows(&auth) { return Err("登录地址不在官方来源中".into()); }
    let label = format!("{}-{}", login_window_label(&flow), &interaction[..interaction.len().min(24)]);
    if let Some(window) = app.get_webview_window(&label) { let _ = window.set_focus(); return Ok(()); }
    let profile = LoginProfile::new()?;
    let nav_policy = policy.clone();
    let nav_app = app.clone();
    let nav_flow = flow.clone();
    let nav_interaction = interaction.clone();
    let nav_target = target.clone();
    let callback_seen = Arc::new(AtomicBool::new(false));
    let nav_seen = callback_seen.clone();
    let popup_app = app.clone();
    let popup_flow = flow.clone();
    let popup_interaction = interaction.clone();
    let popup_label = label.clone();
    let popup_target = target.clone();
    let popup_seen = callback_seen.clone();
    let remote = target.is_remote();
    let window = profile
        .apply(WebviewWindowBuilder::new(&app, label.clone(), WebviewUrl::External(auth)))
        .general_autofill_enabled(false)
        .title(format!("登录 {} 账号", crate::server::core::providers::label_of(provider)))
        .inner_size(1100.0, 820.0).min_inner_size(760.0, 560.0).center()
        .on_navigation(move |url| {
            if !nav_target.check_session(revision) || !login_is_current_for(&nav_app, &nav_flow, &nav_target) {
                return false;
            }
            if remote && nav_policy.is_callback(url) {
                // 远端模式下回环监听器运行在远端服务器而非本机；拦下回环跳转，支持回传的流程直接经管理接口提交。
                if manual_callback && !nav_seen.swap(true, Ordering::SeqCst) {
                    let target = nav_target.clone();
                    let flow = nav_flow.clone();
                    let interaction = nav_interaction.clone();
                    let callback = url.as_str().to_string();
                    let seen = nav_seen.clone();
                    tauri::async_runtime::spawn(async move {
                        submit_managed_callback(&target, revision, &flow, &interaction, &callback, &seen).await;
                    });
                }
                return false;
            }
            nav_policy.allows(url)
        })
        .on_new_window(move |url, _| {
            if !popup_target.check_session(revision) || !login_is_current_for(&popup_app, &popup_flow, &popup_target) {
                return tauri::webview::NewWindowResponse::Deny;
            }
            if remote && policy.is_callback(&url) {
                if manual_callback && !popup_seen.swap(true, Ordering::SeqCst) {
                    let target = popup_target.clone();
                    let flow = popup_flow.clone();
                    let interaction = popup_interaction.clone();
                    let callback = url.as_str().to_string();
                    let seen = popup_seen.clone();
                    tauri::async_runtime::spawn(async move {
                        submit_managed_callback(&target, revision, &flow, &interaction, &callback, &seen).await;
                    });
                }
                return tauri::webview::NewWindowResponse::Deny;
            }
            if url.as_str() != "about:blank" && policy.allows(&url) {
                let handle = popup_app.clone();
                let label = popup_label.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(window) = handle.get_webview_window(&label) { let _ = window.navigate(url); }
                });
            }
            tauri::webview::NewWindowResponse::Deny
        }).build().map_err(|_| "打开内嵌登录窗口失败")?;
    let closed = Arc::new(AtomicBool::new(false));
    let user_closed = closed.clone();
    let close_flow = flow.clone();
    let close_target = target.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::CloseRequested { .. }) && !user_closed.swap(true, Ordering::AcqRel)
            && close_target.check_session(revision) {
            let body = json!({"state":close_flow});
            let target = close_target.clone();
            tauri::async_runtime::spawn(async move {
                let _ = target.call_without_auth_replay("POST", "/api/session/login/cancel", Some(&body)).await;
            });
        }
    });
    let monitor_flow = step["flow"].as_str().ok_or("登录步骤无效")?.to_string();
    let monitor_step = step["id"].as_str().ok_or("登录步骤无效")?.to_string();
    let remaining = step["remainingMs"].as_u64().unwrap_or(0).min(900_000);
    let monitor_target = target;
    tauri::async_runtime::spawn(async move {
        let _profile = profile;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(remaining);
        let mut transient_errors: u32 = 0;
        const MAX_TRANSIENT_ERRORS: u32 = 8;
        tokio::time::sleep(Duration::from_millis(750)).await;
        loop {
            if !login_is_current_for(&app, &monitor_flow, &monitor_target) || !monitor_target.check_session(revision)
                || tokio::time::Instant::now() >= deadline || app.get_webview_window(&label).is_none() { break; }
            match monitor_target.call_without_auth_replay("GET", &path, None).await {
                Ok(value) if value["interaction"]["id"] == monitor_step => {
                    transient_errors = 0;
                }
                Ok(_) => break,
                Err(error) if super::task_gone(&error) || super::target::is_session_lost_error(&error) => break,
                Err(_) => {
                    transient_errors += 1;
                    if transient_errors >= MAX_TRANSIENT_ERRORS {
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
        closed.store(true, Ordering::Release);
        let _ = window.close();
    });
    Ok(())
}
