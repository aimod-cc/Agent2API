use std::time::Duration;

use hyper_util::client::proxy::matcher::Matcher;

use super::types::{CDN_ORIGIN, WEBSITE_ORIGIN};
use crate::server::{
    config,
    core::{egress, proxies::ResolvedProxy, update},
    logging,
};

fn has_system_proxy(url: &str) -> bool {
    url.parse::<axum::http::Uri>()
        .ok()
        .is_some_and(|uri| Matcher::from_system().intercept(&uri).is_some())
}

fn egress_attempts(url: &str) -> Result<Vec<(&'static str, Option<ResolvedProxy>, bool)>, String> {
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

pub async fn request(url: &str) -> Result<reqwest::Response, String> {
    if !url.starts_with(&format!("{WEBSITE_ORIGIN}/")) && !url.starts_with(&format!("{CDN_ORIGIN}/")) {
        return Err("广告请求地址无效".into());
    }
    let mut last_error = "官网广告服务不可用".to_string();
    for (label, proxy, system_proxy) in egress_attempts(url)? {
        let client = egress::resolved_client(proxy.as_ref(), system_proxy, "", &[])?;
        match client
            .get(url)
            .timeout(Duration::from_secs(5))
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::USER_AGENT, "Agent2API-Advertisements/1")
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => return Ok(response),
            Ok(response) => {
                last_error = format!("官网广告服务返回 HTTP {}", response.status().as_u16());
                logging::verbose("[Advertisements]", &format!("经 {label} 访问失败：{last_error}"));
            }
            Err(error) => {
                last_error = egress::describe_error_detail(&error);
                logging::verbose("[Advertisements]", &format!("经 {label} 访问失败：{last_error}"));
            }
        }
    }
    Err(last_error)
}
