//! 第三方社区插件「支持作者」赞助链接白名单解析与规范化。
//!
//! 仅放行主流开源 / 创作赞助平台的明确 HTTPS 路径，防止夹带普通跳转页或广告引流链接。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

const MAX_FUNDING_ITEMS: usize = 3;
const MAX_URL_LEN: usize = 256;
const MAX_LABEL_LEN: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingLink {
    pub url: String,
    pub label: String,
    pub platform: String,
}

fn valid_slug(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 80
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn clean_label(raw: Option<&str>) -> String {
    let Some(text) = raw else {
        return String::new();
    };
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_LABEL_LEN)
        .collect()
}

fn match_platform(parsed: &Url) -> Option<(&'static str, &'static str, String)> {
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = parsed
        .path()
        .split('/')
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .collect();

    match host.as_str() {
        "github.com" => {
            if segments.len() == 2
                && segments[0].eq_ignore_ascii_case("sponsors")
                && valid_slug(segments[1])
            {
                return Some((
                    "github_sponsors",
                    "GitHub Sponsors",
                    format!("https://github.com/sponsors/{}", segments[1]),
                ));
            }
            None
        }
        "afdian.com" | "afdian.net" => {
            if segments.len() == 2
                && matches!(segments[0], "a" | "p")
                && valid_slug(segments[1])
            {
                return Some((
                    "afdian",
                    "爱发电",
                    format!("https://afdian.com/{}/{}", segments[0], segments[1]),
                ));
            }
            if segments.len() == 1
                && segments[0].starts_with('@')
                && valid_slug(&segments[0][1..])
            {
                return Some((
                    "afdian",
                    "爱发电",
                    format!("https://afdian.com/{}", segments[0]),
                ));
            }
            None
        }
        "ko-fi.com" | "www.ko-fi.com" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some(("kofi", "Ko-fi", format!("https://ko-fi.com/{}", segments[0])));
            }
            None
        }
        "buymeacoffee.com" | "www.buymeacoffee.com" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some((
                    "buymeacoffee",
                    "Buy Me a Coffee",
                    format!("https://buymeacoffee.com/{}", segments[0]),
                ));
            }
            None
        }
        "opencollective.com" | "www.opencollective.com" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some((
                    "opencollective",
                    "Open Collective",
                    format!("https://opencollective.com/{}", segments[0]),
                ));
            }
            None
        }
        "patreon.com" | "www.patreon.com" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some((
                    "patreon",
                    "Patreon",
                    format!("https://www.patreon.com/{}", segments[0]),
                ));
            }
            if segments.len() == 2
                && segments[0].eq_ignore_ascii_case("c")
                && valid_slug(segments[1])
            {
                return Some((
                    "patreon",
                    "Patreon",
                    format!("https://www.patreon.com/c/{}", segments[1]),
                ));
            }
            None
        }
        "liberapay.com" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some((
                    "liberapay",
                    "Liberapay",
                    format!("https://liberapay.com/{}", segments[0]),
                ));
            }
            None
        }
        "polar.sh" => {
            if segments.len() == 1 && valid_slug(segments[0]) {
                return Some(("polar", "Polar", format!("https://polar.sh/{}", segments[0])));
            }
            None
        }
        _ => None,
    }
}

pub fn parse_funding_url(raw_url: &str, custom_label: Option<&str>) -> Option<FundingLink> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_URL_LEN
        || trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.port().is_some_and(|port| port != 443) {
        return None;
    }
    let (platform, default_label, normalized_url) = match_platform(&parsed)?;
    let label = clean_label(custom_label);
    Some(FundingLink {
        url: normalized_url,
        label: if label.is_empty() {
            default_label.to_string()
        } else {
            label
        },
        platform: platform.to_string(),
    })
}

/// 解析目录条目或 `pack.json` 中的 `funding` 字段（支持字符串、对象或数组，最多保留 3 条）。
pub fn parse_funding_value(raw: Option<&Value>) -> Vec<FundingLink> {
    let Some(value) = raw else {
        return Vec::new();
    };
    let items: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        Value::Null => return Vec::new(),
        other => vec![other],
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if out.len() >= MAX_FUNDING_ITEMS {
            break;
        }
        let parsed = match item {
            Value::String(text) => parse_funding_url(text, None),
            Value::Object(map) => map.get("url").and_then(Value::as_str).and_then(|url| {
                let custom = map
                    .get("label")
                    .or_else(|| map.get("name"))
                    .or_else(|| map.get("type"))
                    .and_then(Value::as_str);
                parse_funding_url(url, custom)
            }),
            _ => None,
        };
        if let Some(link) = parsed {
            let key = link.url.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(link);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn allows_supported_funding_platforms_and_rejects_arbitrary_urls() {
        let parsed = parse_funding_value(Some(&json!([
            "https://afdian.net/a/demo-author?ref=1",
            { "url": "https://github.com/sponsors/octocat", "label": "赞助作者" },
            "https://github.com/octocat/not-sponsors",
            "https://evil.example.com/ad",
            "http://afdian.com/a/demo-author",
            "https://ko-fi.com/creator_1"
        ])));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].url, "https://afdian.com/a/demo-author");
        assert_eq!(parsed[0].label, "爱发电");
        assert_eq!(parsed[0].platform, "afdian");
        assert_eq!(parsed[1].url, "https://github.com/sponsors/octocat");
        assert_eq!(parsed[1].label, "赞助作者");
        assert_eq!(parsed[2].url, "https://ko-fi.com/creator_1");
    }
}
