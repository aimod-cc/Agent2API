use std::time::Duration;

use super::types::{CDN_ORIGIN, WEBSITE_ORIGIN};
use crate::server::{
    core::{egress, update},
    logging,
};

pub async fn request(url: &str) -> Result<reqwest::Response, String> {
    if !url.starts_with(&format!("{WEBSITE_ORIGIN}/")) && !url.starts_with(&format!("{CDN_ORIGIN}/")) {
        return Err("广告请求地址无效".into());
    }
    let mut last_error = "官网广告服务不可用".to_string();
    for (label, target) in update::client::resolve_egress_candidates()? {
        let client = egress::resolved_client(target.proxy(), target.system_proxy(), "", &[])?;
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
