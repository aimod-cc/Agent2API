use std::time::Duration;

use hyper_util::client::proxy::matcher::Matcher;

use crate::server::{
    config,
    core::{egress, proxies::ResolvedProxy, update},
    logging,
};

pub const DEFAULT_DOCS_BASE_URL: &str = "https://agent2api.dev/api/docs/v1";
pub const MAX_DOCS_BYTES: usize = 4 * 1024 * 1024;

pub fn docs_base_url() -> String {
    if let Ok(raw) = std::env::var("AGENT2API_DOCS_BASE_URL") {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.starts_with("https://") || trimmed.starts_with("http://127.0.0.1") || trimmed.starts_with("http://localhost") {
            return trimmed.to_string();
        }
    }
    DEFAULT_DOCS_BASE_URL.to_string()
}

fn has_system_proxy(url: &str) -> bool {
    url.parse::<axum::http::Uri>()
        .ok()
        .is_some_and(|uri| Matcher::from_system().intercept(&uri).is_some())
}

fn egress_attempts(url: &str) -> Result<Vec<(&'static str, Option<ResolvedProxy>, bool)>, String> {
    if url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost") {
        return Ok(vec![("直连", None, false)]);
    }
    let candidates = update::client::resolve_egress_candidates()?;
    if config::update_proxy().is_some() {
        return Ok(candidates
            .into_iter()
            .map(|(_, proxy)| ("指定的更新出口", proxy, false))
            .collect());
    }
    let mut attempts = Vec::new();
    if has_system_proxy(url) {
        attempts.push(("系统代理", None, true));
    }
    attempts.push(("直连", None, false));
    for (_, proxy) in candidates {
        if proxy.is_some() {
            attempts.push(("EasyClash 混合端口", proxy, false));
        }
    }
    Ok(attempts)
}

pub enum FetchResult {
    NotModified,
    Ok { body: String, etag: Option<String> },
}

pub async fn fetch_json(url: &str, if_none_match: Option<&str>) -> Result<FetchResult, String> {
    let mut last_error = "官网文档服务不可用".to_string();
    for (label, proxy, system_proxy) in egress_attempts(url)? {
        let client = egress::resolved_client(proxy.as_ref(), system_proxy, "", &[])?;
        let mut req = client
            .get(url)
            .timeout(Duration::from_secs(10))
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::USER_AGENT, "Agent2API-Docs/1");
        if let Some(etag) = if_none_match.filter(|s| !s.trim().is_empty()) {
            req = req.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        match req.send().await {
            Ok(response) if response.status() == reqwest::StatusCode::NOT_MODIFIED => {
                return Ok(FetchResult::NotModified);
            }
            Ok(response) if response.status().is_success() => {
                if response
                    .content_length()
                    .is_some_and(|len| len as usize > MAX_DOCS_BYTES)
                {
                    return Err("官网文档体积超过安全上限".into());
                }
                let etag = response
                    .headers()
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|err| format!("读取官网文档失败：{err}"))?;
                if bytes.len() > MAX_DOCS_BYTES {
                    return Err("官网文档体积超过安全上限".into());
                }
                let body = String::from_utf8(bytes.to_vec())
                    .map_err(|_| "官网文档编码无效".to_string())?;
                return Ok(FetchResult::Ok { body, etag });
            }
            Ok(response) => {
                last_error = format!("官网文档服务返回 HTTP {}", response.status().as_u16());
                logging::verbose("[Docs]", &format!("经 {label} 访问失败：{last_error}"));
            }
            Err(error) => {
                last_error = egress::describe_error_detail(&error);
                logging::verbose("[Docs]", &format!("经 {label} 访问失败：{last_error}"));
            }
        }
    }
    Err(last_error)
}
