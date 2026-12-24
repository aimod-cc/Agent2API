use futures::StreamExt;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

pub(super) enum FetchError {
    NotFound(Option<String>),
    Other(String),
}

pub async fn bytes(
    url: &str,
    limit: usize,
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, String> {
    let response = super::website::request(url, None).await?;
    read(response, limit, expected_sha256).await
}

pub(super) async fn npm_metadata(url: &str) -> Result<Option<Vec<u8>>, String> {
    npm_metadata_with_mode(url, false).await
}

pub(super) async fn npm_metadata_live(url: &str) -> Result<Option<Vec<u8>>, String> {
    npm_metadata_with_mode(url, true).await
}

async fn npm_metadata_with_mode(url: &str, live: bool) -> Result<Option<Vec<u8>>, String> {
    let response = if live {
        super::website::request_live(url, None).await?
    } else {
        super::website::request(url, None).await?
    };
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    read(response, 4 * 1024 * 1024, None).await.map(Some)
}

pub(super) async fn github_bytes(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let response = super::website::request(url, None).await?;
    read(response, limit, None).await
}

pub(super) async fn github_metadata(url: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
    github_metadata_with_mode(url, limit, false).await
}

pub(super) async fn github_metadata_live(url: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
    github_metadata_with_mode(url, limit, true).await
}

async fn github_metadata_with_mode(url: &str, limit: usize, live: bool) -> Result<Vec<u8>, FetchError> {
    let response = if live {
        super::website::request_live(url, None)
            .await
            .map_err(FetchError::Other)?
    } else {
        super::website::request(url, None)
            .await
            .map_err(FetchError::Other)?
    };
    if response.status() == StatusCode::NOT_FOUND {
        let server_error = read_error_message(response).await;
        return Err(FetchError::NotFound(server_error));
    }
    read(response, limit, None).await.map_err(FetchError::Other)
}

fn extract_error_message(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let text = value.get("error").and_then(|v| v.as_str())?.trim();
    if text.is_empty() || text.chars().count() > 240 {
        return None;
    }
    Some(text.to_string())
}

async fn read_error_message(response: reqwest::Response) -> Option<String> {
    let mut result = Vec::new();
    let mut stream = response.bytes_stream();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout_at(deadline, stream.next()).await {
        let remain = 4096usize.saturating_sub(result.len());
        if remain == 0 {
            break;
        }
        result.extend_from_slice(&chunk[..chunk.len().min(remain)]);
        if result.len() >= 4096 {
            break;
        }
    }
    extract_error_message(&result)
}

fn format_http_error(status: StatusCode, server_error: Option<String>) -> String {
    if let Some(message) = server_error.filter(|msg| msg != "社区插件资料不存在") {
        return message;
    }
    match status {
        StatusCode::NOT_FOUND => "插件资源不存在或已被移除（HTTP 404）".into(),
        StatusCode::TOO_MANY_REQUESTS => "请求过于频繁，暂时被限流，请稍后重试".into(),
        StatusCode::FORBIDDEN => "没有权限访问该资源或请求被限制（HTTP 403）".into(),
        s if s.is_server_error() => {
            format!("远端服务暂时不可用（HTTP {}），请稍后重试", s.as_u16())
        }
        s => format!("请求失败（HTTP {}）", s.as_u16()),
    }
}

async fn read(
    response: reqwest::Response,
    limit: usize,
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, String> {
    if !response.status().is_success() {
        let status = response.status();
        let server_error = read_error_message(response).await;
        return Err(format_http_error(status, server_error));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err("下载文件超过允许大小".into());
    }
    let mut result = Vec::new();
    let mut stream = response.bytes_stream();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(600);
    while let Some(chunk) = tokio::time::timeout_at(deadline, stream.next())
        .await
        .map_err(|_| "下载等待超时".to_string())?
    {
        let chunk = chunk.map_err(|error| format!("读取下载内容失败：{error}"))?;
        if result.len().saturating_add(chunk.len()) > limit {
            return Err("下载文件超过允许大小".into());
        }
        result.extend_from_slice(&chunk);
        super::operations::download_progress(result.len());
    }
    if let Some(expected) = expected_sha256 {
        if format!("{:x}", Sha256::digest(&result)) != expected {
            return Err("下载文件校验失败，未安装或运行".into());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_friendly_http_errors() {
        assert_eq!(
            format_http_error(StatusCode::NOT_FOUND, Some("社区插件资料不存在".into())),
            "插件资源不存在或已被移除（HTTP 404）"
        );
        assert_eq!(
            format_http_error(StatusCode::NOT_FOUND, Some("这个插件仓库已隐藏或不存在".into())),
            "这个插件仓库已隐藏或不存在"
        );
        assert_eq!(
            format_http_error(StatusCode::TOO_MANY_REQUESTS, None),
            "请求过于频繁，暂时被限流，请稍后重试"
        );
        assert_eq!(
            format_http_error(StatusCode::BAD_GATEWAY, None),
            "远端服务暂时不可用（HTTP 502），请稍后重试"
        );
    }

    #[test]
    fn extracts_json_error_field() {
        assert_eq!(
            extract_error_message(r#"{"success":false,"error":"社区插件来源暂时限流，请稍后再试"}"#.as_bytes()),
            Some("社区插件来源暂时限流，请稍后再试".into())
        );
        assert_eq!(extract_error_message(b"not json"), None);
    }
}
