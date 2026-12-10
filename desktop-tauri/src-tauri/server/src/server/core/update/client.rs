//! 公网请求共用更新出网代理；默认跟随系统代理，显式直连或指定代理失效时不自动回退。

use std::time::Duration;

use serde_json::json;

use crate::server::config;
use crate::server::core::egress;
use crate::server::core::proxies::{
    self, is_direct_config, is_system_proxy_config, resolve_account_proxy, ProxyResolution,
    ResolvedProxy, CLASH_MIXED_UID,
};
use crate::server::logging;

#[derive(Clone, Debug)]
pub(crate) enum UpdateEgress {
    SystemProxy,
    Direct,
    Proxy(ResolvedProxy),
}

impl UpdateEgress {
    pub(crate) fn proxy(&self) -> Option<&ResolvedProxy> {
        match self {
            Self::Proxy(proxy) => Some(proxy),
            Self::SystemProxy | Self::Direct => None,
        }
    }

    pub(crate) fn system_proxy(&self) -> bool {
        matches!(self, Self::SystemProxy)
    }
}

pub(crate) fn resolve_egress_candidates() -> Result<Vec<(String, UpdateEgress)>, String> {
    if let Some(configured) = config::update_proxy() {
        if !is_system_proxy_config(Some(&configured)) {
            if is_direct_config(Some(&configured)) {
                return Ok(vec![("直连".to_string(), UpdateEgress::Direct)]);
            }
            match resolve_account_proxy(Some(&configured)) {
                Some(ProxyResolution::Resolved(proxy)) if proxy.port.is_some() => {
                    let label = if proxy.label.is_empty() {
                        "指定的更新出口".to_string()
                    } else {
                        proxy.label.clone()
                    };
                    return Ok(vec![(label, UpdateEgress::Proxy(proxy))]);
                }
                Some(ProxyResolution::Failed(reason)) => {
                    return Err(format!("指定的更新出口不可用（{reason}）"));
                }
                _ => return Err("指定的更新出口没有可用端口".to_string()),
            }
        }
    }
    let mut candidates = vec![("系统代理".to_string(), UpdateEgress::SystemProxy)];
    if !proxies::system::has_active_https_proxy() {
        if let Some(resolution) = resolve_account_proxy(Some(&json!({
            "source": "clash",
            "listenerUid": CLASH_MIXED_UID,
        }))) {
            if let Some(proxy) = resolution.resolved() {
                if proxy.port.is_some() {
                    let label = if proxy.label.is_empty() {
                        "EasyClash 混合端口".to_string()
                    } else {
                        proxy.label.clone()
                    };
                    candidates.push((label, UpdateEgress::Proxy(proxy.clone())));
                }
            } else if let Some(error) = resolution.error() {
                logging::verbose("[Update]", &format!("EasyClash 出口不可用（{error}），仅跟随系统代理"));
            }
        }
    }
    Ok(candidates)
}

/// 普通公网资源只复用出口，不使用更新地址白名单或发送凭证。
pub async fn fetch_public(
    url: &str,
    headers: &[(String, String)],
    timeout_ms: Option<u64>,
) -> Result<reqwest::Response, String> {
    let host = url::Url::parse(url).ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .unwrap_or_else(|| url.to_string());
    let candidates = resolve_egress_candidates()?;
    let mut last_error = "未知错误".to_string();
    for (label, target) in candidates {
        let client = egress::client_for_policy(target.proxy(), target.system_proxy());
        let mut builder = client.get(url);
        if let Some(timeout_ms) = timeout_ms {
            builder = builder.timeout(Duration::from_millis(timeout_ms));
        }
        for (name, value) in headers {
            if !name.eq_ignore_ascii_case("authorization") {
                builder = builder.header(name.as_str(), value.as_str());
            }
        }
        match builder.send().await {
            Ok(response) => return Ok(response),
            Err(error) => {
                last_error = egress::describe_error_detail(&error);
                logging::verbose("[Network]", &format!("经 {label} 访问 {host} 失败：{last_error}"));
            }
        }
    }
    Err(format!("无法连接 {host}：{last_error}"))
}
