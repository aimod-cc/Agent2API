//! 账号型搜索与网页抓取的宿主接线：配置只存账号引用，上游协议与凭证全部留在插件。
//! 可选动作沿用 admin.action，不升级基础握手；能力探测不发上游请求。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::normalize::{
    clip, web_source_dedup_key, SourceDraft, MAX_CONTENT_LENGTH, MAX_FETCHED_CONTENT_LENGTH,
    MAX_TITLE_LENGTH,
};
use super::search::{FetchErrorItem, FetchPageDraft, LongQueryPolicy};
use super::{ProviderConfig, SearchError, SearchErrorCode};
use crate::server::core::account_store::AccountStore;
use crate::server::core::plugin_host;
use crate::server::core::providers::adapter::{ProviderAdapter, WebSearchCapability};

const CAPABILITIES: &str = "web-search.capabilities";
const SEARCH: &str = "web-search.search";
const FETCH: &str = "web-fetch.fetch";

fn configuration(message: &str) -> SearchError {
    SearchError::new(SearchErrorCode::Configuration, message)
}

/// 公开账号视图只投影 id/name/enabled，不能把整条账号或插件 secret 送给前端。
fn account_options(store: &AccountStore, provider: &str) -> Vec<Value> {
    store.list_visible_accounts().get("accounts").and_then(Value::as_array)
        .into_iter().flatten()
        .filter(|account| account.get("provider").and_then(Value::as_str) == Some(provider))
        .filter_map(|account| {
            let id = account.get("id")?.as_str()?;
            let name = account.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).unwrap_or(id);
            Some(json!({ "id": id, "name": name, "enabled": account.get("enabled").and_then(Value::as_bool).unwrap_or(true) }))
        }).collect()
}

pub(super) fn validate_account(store: &AccountStore, provider: &str, account_id: &str) -> Result<(), SearchError> {
    if account_id.is_empty() { return Err(configuration("请先选择要绑定的账号")); }
    let snapshot = store.list_accounts();
    let account = snapshot.get("accounts").and_then(Value::as_array).into_iter().flatten()
        .find(|account| account.get("id").and_then(Value::as_str) == Some(account_id))
        .ok_or_else(|| configuration("已绑定的账号不存在，请重新选择"))?;
    if account.get("provider").and_then(Value::as_str) != Some(provider) {
        return Err(configuration("绑定账号不属于该提供商，请重新选择"));
    }
    if account.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(configuration("已绑定的账号已停用"));
    }
    Ok(())
}

async fn capability(
    store: &AccountStore,
    provider: &str,
) -> Result<(Arc<dyn ProviderAdapter>, WebSearchCapability), SearchError> {
    let adapter = plugin_host::lookup(provider)
        .ok_or_else(|| configuration("提供商插件未安装或未启用"))?;
    if let Some(cap) = adapter.web_search_capability() {
        return Ok((adapter, cap));
    }
    let metadata = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.admin_action(store, "", CAPABILITIES, &json!({})),
    )
    .await
    .map_err(|_| SearchError::new(SearchErrorCode::ProviderUnavailable, "提供商插件暂不可用"))?
    .map_err(|error| {
        if error.status_code == 501 || error.code.as_deref() == Some("unsupported") {
            configuration("当前提供商插件不支持账号搜索或网页抓取，请更新插件")
        } else {
            SearchError::new(
                SearchErrorCode::ProviderUnavailable,
                "无法确认插件搜索/抓取能力，请更新或重启提供商插件",
            )
        }
    })?;
    let cap = WebSearchCapability::from_metadata(&metadata).ok_or_else(|| {
        let has_any = metadata.get("search").and_then(Value::as_bool) == Some(true)
            || metadata.get("fetch").and_then(Value::as_bool) == Some(true);
        if metadata.get("version").and_then(Value::as_u64) != Some(1) || !has_any {
            configuration("当前提供商插件不支持账号搜索或网页抓取，请更新插件")
        } else {
            configuration("插件搜索/抓取能力声明不完整，请更新插件")
        }
    })?;
    Ok((adapter, cap))
}

fn effective_account_limit(entry: &ProviderConfig, cap: &WebSearchCapability) -> Option<usize> {
    if !cap.supports_search || !cap.supports_max_results {
        return None;
    }
    let upper = cap.max_results_limit.unwrap_or(10);
    let default = cap.default_max_results.unwrap_or_else(|| upper.min(10));
    Some(entry.max_results.unwrap_or(default).clamp(1, upper))
}

pub(super) async fn provider_row(store: &AccountStore, provider: String, entry: ProviderConfig) -> Value {
    let options = account_options(store, &provider);
    let account_name = options.iter().find(|account| account["id"] == entry.account_id)
        .and_then(|account| account.get("name")).and_then(Value::as_str).unwrap_or("");
    let support = capability(store, &provider).await;
    let account = validate_account(store, &provider, &entry.account_id);
    let error = support.as_ref().err().or_else(|| account.as_ref().err());
    let configured = support.is_ok() && account.is_ok();
    let cap = support.as_ref().ok().map(|(_, cap)| cap);
    let supports_search = cap.map_or_else(
        || super::BUILTIN_ACCOUNT_PROVIDERS.contains(&provider.as_str()),
        |cap| cap.supports_search,
    );
    let supports_fetch = cap.is_some_and(|cap| cap.supports_fetch);
    let max_results = cap.and_then(|cap| effective_account_limit(&entry, cap));
    json!({
        "provider": provider,
        "display_name": super::provider_display_name(&provider),
        "auth_type": "account",
        "supports_search": supports_search,
        "supports_fetch": supports_fetch,
        "supports_max_results": cap.is_some_and(|cap| cap.supports_search && cap.supports_max_results),
        "max_results": max_results,
        "default_max_results": cap.and_then(|cap| cap.default_max_results),
        "max_results_limit": cap.and_then(|cap| cap.max_results_limit),
        "max_fetch_urls": cap.and_then(|cap| cap.max_fetch_urls),
        "available": support.is_ok(),
        "configured": configured,
        "enabled": entry.enabled,
        "account_id": entry.account_id,
        "account_name": account_name,
        "accounts": options,
        "max_query_chars": cap.and_then(|cap| cap.max_query_chars),
        "unavailable_reason": error.map(|error| error.message.as_str()),
        "key_hint": Value::Null,
        "updated_at": if entry.updated_at > 0 { json!(entry.updated_at) } else { Value::Null },
    })
}

#[derive(Clone)]
pub(super) enum SearchSource {
    Key {
        provider: String,
        configured_limit: usize,
        hard_limit: usize,
        max_query_chars: Option<usize>,
    },
    Account {
        provider: String,
        account_id: String,
        adapter: Arc<dyn ProviderAdapter>,
        capability: WebSearchCapability,
        configured_limit: Option<usize>,
    },
}

impl SearchSource {
    pub(super) fn provider(&self) -> &str {
        match self { Self::Key { provider, .. } | Self::Account { provider, .. } => provider }
    }

    fn max_query_chars(&self) -> Option<usize> {
        match self {
            Self::Key { max_query_chars, .. } => *max_query_chars,
            Self::Account { capability, .. } => capability.max_query_chars,
        }
    }

    pub(super) async fn search(
        &self,
        store: &AccountStore,
        query: &str,
        timeout: u64,
        requested_limit: Option<usize>,
        policy: LongQueryPolicy,
    ) -> Result<Vec<SourceDraft>, SearchError> {
        let effective_query = super::search::apply_query_policy(query, self.max_query_chars(), policy)?;
        match self {
            Self::Key { provider, configured_limit, hard_limit, .. } => {
                let limit = requested_limit
                    .map_or(*configured_limit, |req| req.min(*configured_limit))
                    .clamp(1, *hard_limit);
                super::providers::search(provider, &effective_query, timeout, limit).await
            }
            Self::Account { provider, account_id, adapter, capability, configured_limit } => {
                validate_account(store, provider, account_id)?;
                let mut payload = json!({ "query": effective_query, "timeout_seconds": timeout });
                let result_cap = if capability.supports_max_results {
                    let upper = capability.max_results_limit.unwrap_or(10);
                    let base = configured_limit
                        .or(capability.default_max_results)
                        .unwrap_or_else(|| upper.min(10))
                        .clamp(1, upper);
                    let limit = requested_limit.map_or(base, |req| req.min(base)).clamp(1, upper);
                    payload["max_results"] = json!(limit);
                    Some(limit)
                } else {
                    requested_limit
                };
                let result = tokio::time::timeout(
                    Duration::from_secs(timeout.saturating_add(2)),
                    adapter.admin_action(store, account_id, SEARCH, &payload),
                )
                .await
                .map_err(|_| SearchError::new(SearchErrorCode::TimedOut, "搜索请求超时"))?
                .map_err(|error| action_failure(error, false))?;
                let mut rows = source_rows(provider, &result)?;
                if let Some(cap) = result_cap {
                    rows.truncate(cap);
                }
                Ok(rows)
            }
        }
    }
}

pub(super) async fn prepare(store: &AccountStore, provider: &str, entry: &ProviderConfig) -> Result<SearchSource, SearchError> {
    if super::is_account_provider(provider) {
        validate_account(store, provider, &entry.account_id)?;
        let (adapter, capability) = capability(store, provider).await?;
        if !capability.supports_search {
            return Err(configuration("当前提供商插件不支持账号搜索"));
        }
        let configured_limit = effective_account_limit(entry, &capability);
        Ok(SearchSource::Account {
            provider: provider.to_string(),
            account_id: entry.account_id.clone(),
            adapter,
            capability,
            configured_limit,
        })
    } else {
        if !super::provider_keys::has_keys(entry) { return Err(configuration("提供商尚未配置有效密钥")); }
        let meta = super::providers::api_provider_meta(provider)
            .ok_or_else(|| configuration("未知的搜索提供商"))?;
        let configured_limit = entry
            .max_results
            .unwrap_or(meta.default_max_results)
            .clamp(1, meta.max_results_limit);
        Ok(SearchSource::Key {
            provider: provider.to_string(),
            configured_limit,
            hard_limit: meta.max_results_limit,
            max_query_chars: meta.max_query_chars,
        })
    }
}

#[derive(Clone)]
pub(super) struct AccountFetchSource {
    provider: String,
    account_id: String,
    adapter: Arc<dyn ProviderAdapter>,
    capability: WebSearchCapability,
}

impl AccountFetchSource {
    pub(super) async fn fetch(
        &self,
        store: &AccountStore,
        urls: &[String],
        timeout: u64,
    ) -> Result<(Vec<FetchPageDraft>, Vec<FetchErrorItem>), SearchError> {
        validate_account(store, &self.provider, &self.account_id)?;
        let chunk_size = self.capability.max_fetch_urls.unwrap_or(10).clamp(1, 10);
        let mut all_pages = Vec::new();
        let mut all_errors = Vec::new();
        // 绑定同一账号的抓取批次串行执行，避免对同一上游账号并发触发风控。
        for chunk in urls.chunks(chunk_size) {
            let payload = json!({
                "urls": chunk,
                "timeout_seconds": timeout,
            });
            let result = tokio::time::timeout(
                Duration::from_secs(timeout.saturating_add(2)),
                self.adapter
                    .admin_action(store, &self.account_id, FETCH, &payload),
            )
            .await
            .map_err(|_| SearchError::new(SearchErrorCode::TimedOut, "网页抓取请求超时"))?
            .map_err(|error| action_failure(error, true))?;
            let (pages, errors) = fetch_rows(&self.provider, chunk, &result)?;
            all_pages.extend(pages);
            all_errors.extend(errors);
        }
        Ok((all_pages, all_errors))
    }
}

pub(super) async fn prepare_fetch(
    store: &AccountStore,
    provider: &str,
    entry: &ProviderConfig,
) -> Result<AccountFetchSource, SearchError> {
    validate_account(store, provider, &entry.account_id)?;
    let (adapter, capability) = capability(store, provider).await?;
    if !capability.supports_fetch {
        return Err(configuration("当前提供商插件不支持账号网页抓取，请更新插件"));
    }
    Ok(AccountFetchSource {
        provider: provider.to_string(),
        account_id: entry.account_id.clone(),
        adapter,
        capability,
    })
}

fn action_failure(error: crate::server::errors::GatewayError, is_fetch: bool) -> SearchError {
    let (code, message) = match error.code.as_deref() {
        Some("invalid_input") => (
            SearchErrorCode::InvalidInput,
            if is_fetch { "网页抓取参数不符合该来源的要求" } else { "搜索参数不符合该来源的要求" },
        ),
        Some("configuration") => (
            SearchErrorCode::Configuration,
            if is_fetch {
                "账号网页抓取配置不完整，请重新选择账号或更新插件"
            } else {
                "账号搜索配置不完整，请重新选择账号或更新插件"
            },
        ),
        _ if error.status_code == 401 => (
            SearchErrorCode::InvalidProviderKey,
            if is_fetch { "网页抓取账号登录态已失效，请重新登录" } else { "搜索账号登录态已失效，请重新登录" },
        ),
        _ if matches!(error.status_code, 402 | 429) => (
            SearchErrorCode::RateLimited,
            if is_fetch { "网页抓取额度已用完或触发限流" } else { "搜索额度已用完或触发限流" },
        ),
        _ if error.status_code == 504 => (
            SearchErrorCode::TimedOut,
            if is_fetch { "网页抓取请求超时" } else { "搜索请求超时" },
        ),
        _ if error.status_code == 501 => (
            SearchErrorCode::Configuration,
            if is_fetch {
                "当前提供商插件不支持账号网页抓取，请更新插件"
            } else {
                "当前提供商插件不支持账号搜索，请更新插件"
            },
        ),
        _ if error.status_code == 403 => (
            SearchErrorCode::ProviderUnavailable,
            if is_fetch { "网页抓取服务拒绝了该账号，请检查账号权限" } else { "搜索服务拒绝了该账号，请检查账号权限" },
        ),
        _ => (
            SearchErrorCode::ProviderUnavailable,
            if is_fetch {
                "账号网页抓取暂不可用，请检查账号及插件状态"
            } else {
                "账号搜索暂不可用，请检查账号及插件状态"
            },
        ),
    };
    // 插件错误可能包含认证或代理内部信息，公开层只回稳定错误说明。
    SearchError::new(code, message)
}

fn parse_valid_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

fn parse_error_code(raw: Option<&str>) -> SearchErrorCode {
    match raw.unwrap_or("").trim() {
        "invalid_provider_key" => SearchErrorCode::InvalidProviderKey,
        "quota_exhausted" => SearchErrorCode::QuotaExhausted,
        "rate_limited" => SearchErrorCode::RateLimited,
        "timed_out" => SearchErrorCode::TimedOut,
        "no_results" => SearchErrorCode::NoResults,
        "configuration" => SearchErrorCode::Configuration,
        "invalid_input" => SearchErrorCode::InvalidInput,
        "permission_denied" => SearchErrorCode::PermissionDenied,
        _ => SearchErrorCode::ProviderUnavailable,
    }
}

fn source_rows(provider: &str, value: &Value) -> Result<Vec<SourceDraft>, SearchError> {
    let rows = value.get("sources").and_then(Value::as_array)
        .ok_or_else(|| SearchError::new(SearchErrorCode::ProviderUnavailable, "插件返回的搜索来源格式不正确"))?;
    Ok(rows.iter().take(200).filter_map(|row| {
        let url = parse_valid_web_url(row.get("url").and_then(Value::as_str)?)?;
        let title = row.get("title").and_then(Value::as_str).unwrap_or(&url).trim();
        let content = row.get("content").and_then(Value::as_str).unwrap_or("").trim();
        let date = row.get("publishedDate").and_then(Value::as_str).map(str::trim)
            .filter(|value| !value.is_empty()).map(|value| clip(value, 100));
        Some(SourceDraft {
            url: url.clone(),
            title: clip(if title.is_empty() { &url } else { title }, MAX_TITLE_LENGTH),
            content: clip(content, MAX_CONTENT_LENGTH),
            published_date: date,
            providers: vec![super::provider_display_name(provider)],
        })
    }).collect())
}

pub(super) fn fetch_rows(
    provider: &str,
    requested_urls: &[String],
    value: &Value,
) -> Result<(Vec<FetchPageDraft>, Vec<FetchErrorItem>), SearchError> {
    let raw_pages = value.get("pages").and_then(Value::as_array);
    let raw_errors = value.get("errors").and_then(Value::as_array);
    if raw_pages.is_none() && raw_errors.is_none() {
        return Err(SearchError::new(
            SearchErrorCode::ProviderUnavailable,
            "插件返回的网页抓取格式不正确",
        ));
    }

    let display_name = super::provider_display_name(provider);
    let mut by_dedup: HashMap<String, String> = HashMap::new();
    for url in requested_urls {
        let key = web_source_dedup_key(url);
        if !key.is_empty() {
            by_dedup.entry(key).or_insert_with(|| url.clone());
        }
    }

    let match_requested = |candidate: Option<&str>, final_url: &str| -> String {
        for raw in [candidate, Some(final_url)].into_iter().flatten() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(exact) = requested_urls.iter().find(|u| u.as_str() == trimmed) {
                return exact.clone();
            }
            let dedup = web_source_dedup_key(trimmed);
            if let Some(mapped) = by_dedup.get(&dedup) {
                return mapped.clone();
            }
        }
        if requested_urls.len() == 1 {
            requested_urls[0].clone()
        } else {
            candidate
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(final_url)
                .to_string()
        }
    };

    let mut parsed_pages = Vec::new();
    if let Some(rows) = raw_pages {
        for row in rows.iter().take(requested_urls.len().max(10)) {
            let requested_raw = row
                .get("requestedUrl")
                .or_else(|| row.get("requested_url"))
                .and_then(Value::as_str);
            let final_url = row
                .get("url")
                .and_then(Value::as_str)
                .and_then(parse_valid_web_url)
                .or_else(|| requested_raw.and_then(parse_valid_web_url));
            let Some(url) = final_url else { continue };
            let content_raw = row
                .get("content")
                .or_else(|| row.get("markdown"))
                .or_else(|| row.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let content = clip(content_raw, MAX_FETCHED_CONTENT_LENGTH);
            if content.is_empty() {
                continue;
            }
            let title_raw = row.get("title").and_then(Value::as_str).unwrap_or("").trim();
            let title = clip(
                if title_raw.is_empty() { &url } else { title_raw },
                MAX_TITLE_LENGTH,
            );
            let published_date = row
                .get("publishedDate")
                .or_else(|| row.get("published_date"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| clip(value, 100));
            let requested_url = match_requested(requested_raw, &url);
            parsed_pages.push(FetchPageDraft {
                requested_url,
                title,
                url,
                published_date,
                providers: vec![display_name.clone()],
                content,
            });
        }
    }

    // 保持输入 URL 顺序，避免插件并发抓取导致页码顺序抖动。
    let mut pages = Vec::with_capacity(parsed_pages.len());
    let mut matched_pages = HashSet::new();
    let mut succeeded_urls = HashSet::new();
    for target in requested_urls {
        if let Some((index, page)) = parsed_pages
            .iter()
            .enumerate()
            .find(|(idx, page)| !matched_pages.contains(idx) && page.requested_url == *target)
        {
            matched_pages.insert(index);
            succeeded_urls.insert(target.clone());
            pages.push(page.clone());
        }
    }
    for (index, page) in parsed_pages.into_iter().enumerate() {
        if !matched_pages.contains(&index) {
            succeeded_urls.insert(page.requested_url.clone());
            pages.push(page);
        }
    }

    let mut errors = Vec::new();
    let mut errored_urls = HashSet::new();
    if let Some(items) = raw_errors {
        for item in items.iter().take(requested_urls.len().max(10)) {
            let raw_url = item.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if raw_url.is_empty() {
                continue;
            }
            let mapped_url = match_requested(Some(raw_url), raw_url);
            if succeeded_urls.contains(&mapped_url) || !errored_urls.insert(mapped_url.clone()) {
                continue;
            }
            let code = parse_error_code(item.get("code").and_then(Value::as_str));
            let msg = item
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| clip(value, 500))
                .unwrap_or_else(|| "未能抓取该网页内容".to_string());
            errors.push(FetchErrorItem {
                url: mapped_url,
                code,
                message: msg,
            });
        }
    }

    for target in requested_urls {
        if !succeeded_urls.contains(target) && !errored_urls.contains(target) {
            errors.push(FetchErrorItem {
                url: target.clone(),
                code: SearchErrorCode::NoResults,
                message: "未能提取到有效网页正文".to_string(),
            });
        }
    }

    Ok((pages, errors))
}

pub async fn test_provider(store: &AccountStore, provider: &str, key_id: Option<&str>, operation: &str) -> Value {
    if !super::is_account_provider(provider) {
        return super::providers::test_provider(provider, key_id, operation).await;
    }
    let started = crate::server::logging::now_ms();
    let entry = super::load().providers.get(provider).cloned().unwrap_or_default();
    let timeout = super::timeout_seconds(super::WEB_SEARCH_SERVICE_ID);

    let effective_op = if operation == "fetch" {
        "fetch"
    } else if !super::is_account_search_provider(provider) && super::is_account_fetch_provider(provider) {
        "fetch"
    } else {
        "search"
    };

    if effective_op == "fetch" {
        let result = match prepare_fetch(store, provider, &entry).await {
            Ok(source) => source.fetch(store, &["https://example.com".to_string()], timeout).await,
            Err(error) => Err(error),
        };
        let duration = crate::server::logging::now_ms() - started;
        return match result {
            Ok((pages, _)) if !pages.is_empty() => json!({
                "success": true,
                "provider": provider,
                "operation": "fetch",
                "result_count": pages.len(),
                "duration_ms": duration,
            }),
            Ok((_, errors)) => {
                let first = errors.first();
                json!({
                    "success": false,
                    "provider": provider,
                    "operation": "fetch",
                    "code": first.map(|e| e.code.as_str()).unwrap_or("no_results"),
                    "error": first.map(|e| e.message.as_str()).unwrap_or("抓取提供商没有返回有效页面"),
                    "duration_ms": duration,
                })
            }
            Err(error) => json!({
                "success": false,
                "provider": provider,
                "operation": "fetch",
                "code": error.code.as_str(),
                "error": error.message,
                "duration_ms": duration,
            }),
        };
    }

    let result = match prepare(store, provider, &entry).await {
        Ok(source) => source.search(
            store,
            "Agent2API connectivity check",
            timeout,
            Some(5),
            LongQueryPolicy::Truncate,
        ).await,
        Err(error) => Err(error),
    };
    let duration = crate::server::logging::now_ms() - started;
    match result {
        Ok(sources) if !sources.is_empty() => json!({
            "success": true,
            "provider": provider,
            "operation": "search",
            "result_count": sources.len(),
            "duration_ms": duration,
        }),
        Ok(_) => json!({
            "success": false,
            "provider": provider,
            "operation": "search",
            "code": "no_results",
            "error": "搜索提供商没有返回来源",
            "duration_ms": duration,
        }),
        Err(error) => json!({
            "success": false,
            "provider": provider,
            "operation": "search",
            "code": error.code.as_str(),
            "error": error.message,
            "duration_ms": duration,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::providers::adapter::WebSearchCapability;

    #[test]
    fn web_search_capability_supports_search_only_fetch_only_and_both() {
        // 旧版仅搜索插件（无 fetch 字段）保持完全向后兼容
        let legacy_search = WebSearchCapability::from_metadata(&json!({
            "version": 1,
            "search": true,
            "max_query_chars": 4000,
            "supports_max_results": true,
            "default_max_results": 8,
            "max_results_limit": 20
        }))
        .expect("legacy search-only capability should parse");
        assert!(legacy_search.supports_search);
        assert!(!legacy_search.supports_fetch);
        assert_eq!(legacy_search.max_query_chars, Some(4000));
        assert_eq!(legacy_search.max_fetch_urls, None);

        // 纯抓取插件：不声明 search / max_query_chars 也能接入网页抓取
        let fetch_only = WebSearchCapability::from_metadata(&json!({
            "version": 1,
            "fetch": true,
            "max_fetch_urls": 1
        }))
        .expect("fetch-only capability should parse");
        assert!(!fetch_only.supports_search);
        assert!(fetch_only.supports_fetch);
        assert_eq!(fetch_only.max_query_chars, None);
        assert_eq!(fetch_only.max_fetch_urls, Some(1));

        // 双能力插件，超过 10 的 max_fetch_urls 自动收敛至 10
        let both = WebSearchCapability::from_metadata(&json!({
            "version": 1,
            "search": true,
            "fetch": true,
            "max_query_chars": 2000,
            "max_fetch_urls": 50
        }))
        .expect("dual capability should parse");
        assert!(both.supports_search);
        assert!(both.supports_fetch);
        assert_eq!(both.max_query_chars, Some(2000));
        assert_eq!(both.max_fetch_urls, Some(10));

        // 既不支持搜索也不支持抓取，或版本不对时拒绝
        assert!(WebSearchCapability::from_metadata(&json!({ "version": 1, "search": false, "fetch": false })).is_none());
        assert!(WebSearchCapability::from_metadata(&json!({ "version": 2, "fetch": true })).is_none());
        // search=true 但缺 max_query_chars 仍拒绝
        assert!(WebSearchCapability::from_metadata(&json!({ "version": 1, "search": true, "fetch": true })).is_none());
    }

    #[test]
    fn fetch_rows_normalizes_order_aliases_errors_and_missing_urls() {
        let urls = vec![
            "https://example.com/first".to_string(),
            "https://example.com/second".to_string(),
            "https://example.com/missing".to_string(),
        ];
        // 插件乱序返回，且第 1 条发生重定向、用 markdown 别名字段，第 2 条返回 error，第 3 条遗漏
        let response = json!({
            "pages": [
                {
                    "requested_url": "https://example.com/first",
                    "url": "https://example.com/first-redirected",
                    "title": "First Title",
                    "markdown": "# Hello from markdown",
                    "published_date": "2026-12-20"
                }
            ],
            "errors": [
                {
                    "url": "https://example.com/second",
                    "code": "rate_limited",
                    "message": "upstream 429"
                }
            ]
        });

        let (pages, errors) = fetch_rows("qoder", &urls, &response).expect("should parse fetch rows");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].requested_url, "https://example.com/first");
        assert_eq!(pages[0].url, "https://example.com/first-redirected");
        assert_eq!(pages[0].title, "First Title");
        assert_eq!(pages[0].content, "# Hello from markdown");
        assert_eq!(pages[0].published_date.as_deref(), Some("2026-12-20"));

        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].url, "https://example.com/second");
        assert_eq!(errors[0].code, SearchErrorCode::RateLimited);
        assert_eq!(errors[0].message, "upstream 429");
        assert_eq!(errors[1].url, "https://example.com/missing");
        assert_eq!(errors[1].code, SearchErrorCode::NoResults);
    }

    #[test]
    fn fetch_rows_rejects_malformed_payload_and_credentialed_urls() {
        let urls = vec!["https://example.com/a".to_string()];
        let err = fetch_rows("qoder", &urls, &json!({ "ok": true })).unwrap_err();
        assert_eq!(err.code, SearchErrorCode::ProviderUnavailable);

        let (pages, errors) = fetch_rows(
            "qoder",
            &urls,
            &json!({
                "pages": [
                    { "url": "https://user:pass@example.com/a", "content": "secret" }
                ]
            }),
        )
        .expect("invalid page url should be dropped and filled as missing");
        assert!(pages.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, SearchErrorCode::NoResults);
    }
}
