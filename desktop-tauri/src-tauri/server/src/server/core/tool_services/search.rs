//! 网络搜索的批量编排（搜索 + 抓取）。
//!
//! ── 搜索 ────────────────────────────────────────────────────
//! queries 1~10 条，可并发；每条 query 并发后台选中的**全部**提供商，单条
//! query 内先合并各家重复来源；跨 query 再按全局编号去重（最多 100 条来源）。
//! 部分上游失败时返回成功结果 + warnings；全部 query 失败时由 HTTP 层回错误
//! 状态。响应形状与 OmniProxy 的 Skill 端点逐字段一致。
//!
//! ── 抓取 ────────────────────────────────────────────────────
//! urls 1~10 条，保持输入顺序，尽量部分成功；只接受公网 http/https。

use serde_json::{json, Value};

use super::normalize::{
    dedupe_strings, deduplicate_sources, normalize_fetch_urls, truncate_query, web_source_dedup_key,
    SourceDraft, FETCH_NOTICE, MAX_BATCH_ITEMS, MAX_QUERY_RESULT_LIMIT, SEARCH_NOTICE,
};
use super::{account_search, providers};
use crate::server::core::account_store::AccountStore;
use crate::server::core::key_scope::{self, KeyScope};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchErrorCode {
    InvalidProviderKey,
    QuotaExhausted,
    RateLimited,
    TimedOut,
    NoResults,
    ProviderUnavailable,
    Configuration,
    InvalidInput,
    PermissionDenied,
}

impl SearchErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidProviderKey => "invalid_provider_key",
            Self::QuotaExhausted => "quota_exhausted",
            Self::RateLimited => "rate_limited",
            Self::TimedOut => "timed_out",
            Self::NoResults => "no_results",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::Configuration => "configuration",
            Self::InvalidInput => "invalid_input",
            Self::PermissionDenied => "permission_denied",
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::InvalidInput => 400,
            Self::PermissionDenied => 403,
            Self::QuotaExhausted => 402,
            Self::RateLimited => 429,
            Self::Configuration => 503,
            Self::TimedOut => 504,
            _ => 502,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SearchError {
    pub code: SearchErrorCode,
    pub message: String,
    pub reset_at: Option<i64>,
}

impl SearchError {
    pub fn new(code: SearchErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), reset_at: None }
    }
}

#[derive(Clone, Debug)]
pub struct FetchErrorItem {
    pub url: String,
    pub code: SearchErrorCode,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct FetchPageDraft {
    pub requested_url: String,
    pub title: String,
    pub url: String,
    pub published_date: Option<String>,
    pub providers: Vec<String>,
    pub content: String,
}

impl FetchPageDraft {
    pub fn from_source(requested_url: String, source: SourceDraft) -> Self {
        Self {
            requested_url,
            title: source.title,
            url: source.url,
            published_date: source.published_date,
            providers: source.providers,
            content: source.content,
        }
    }
}

fn source_json(number: usize, source: &SourceDraft) -> Value {
    json!({
        "number": number,
        "title": source.title,
        "url": source.url,
        "publishedDate": source.published_date,
        "providers": source.providers,
        "content": source.content,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongQueryPolicy {
    Truncate,
    Skip,
    Error,
}

impl LongQueryPolicy {
    pub fn parse(value: &str) -> Self {
        match value {
            "skip" => Self::Skip,
            "error" => Self::Error,
            _ => Self::Truncate,
        }
    }
}

pub(super) fn apply_query_policy(
    query: &str,
    max_chars: Option<usize>,
    policy: LongQueryPolicy,
) -> Result<String, SearchError> {
    let Some(max_chars) = max_chars else {
        return Ok(query.to_string());
    };
    if query.chars().count() <= max_chars {
        return Ok(query.to_string());
    }
    match policy {
        LongQueryPolicy::Truncate => Ok(truncate_query(query, max_chars)),
        LongQueryPolicy::Skip => Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("搜索词超过 {max_chars} 个字符上限，已跳过"),
        )),
        LongQueryPolicy::Error => Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("该搜索来源最多接受 {max_chars} 个字符"),
        )),
    }
}

fn parse_positive_limit(value: &Value, field: &str) -> Result<usize, SearchError> {
    let Some(number) = value.as_u64() else {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must be an integer between 1 and {MAX_QUERY_RESULT_LIMIT}"),
        ));
    };
    let Ok(limit) = usize::try_from(number) else {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must be an integer between 1 and {MAX_QUERY_RESULT_LIMIT}"),
        ));
    };
    if !(1..=MAX_QUERY_RESULT_LIMIT).contains(&limit) {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must be an integer between 1 and {MAX_QUERY_RESULT_LIMIT}"),
        ));
    }
    Ok(limit)
}

/// 解析搜索请求体中的单条结果上限（支持 `limit` 及别名 `max_results`）。
pub fn extract_limit(payload: &Value) -> Result<Option<usize>, SearchError> {
    let limit = match payload.get("limit") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_positive_limit(value, "limit")?),
    };
    let alias = match payload.get("max_results") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_positive_limit(value, "max_results")?),
    };
    match (limit, alias) {
        (Some(a), Some(b)) if a != b => Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            "limit and max_results must match when both are provided",
        )),
        (Some(a), _) => Ok(Some(a)),
        (None, b) => Ok(b),
    }
}

/// 校验 queries / urls 的批量入参（1~10 条非空字符串）
pub fn batch_items(values: Option<&Value>, field: &str) -> Result<Vec<String>, SearchError> {
    let Some(items) = values.and_then(Value::as_array) else {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must contain between 1 and {MAX_BATCH_ITEMS} strings"),
        ));
    };
    if items.is_empty() || items.len() > MAX_BATCH_ITEMS {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must contain between 1 and {MAX_BATCH_ITEMS} strings"),
        ));
    }
    let result: Vec<String> = items
        .iter()
        .map(|item| item.as_str().map(str::trim).unwrap_or("").to_string())
        .collect();
    if result.iter().any(String::is_empty) {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            format!("{field} must contain only non-empty strings"),
        ));
    }
    Ok(result)
}

struct QueryOutcome {
    query: String,
    sources: Vec<SourceDraft>,
    error: Option<SearchError>,
    warnings: Vec<String>,
}

async fn search_one_query(
    store: &AccountStore,
    query: String,
    sources_to_use: &[account_search::SearchSource],
    timeout: u64,
    limit: Option<usize>,
    policy: LongQueryPolicy,
    skipped: &[String],
) -> QueryOutcome {
    let calls = sources_to_use.iter().map(|source| async {
        (source.provider(), source.search(store, &query, timeout, limit, policy).await)
    });
    let outcomes = futures::future::join_all(calls).await;
    let mut warnings = skipped.to_vec();
    let mut sources = Vec::new();
    let mut first_error: Option<SearchError> = None;
    let mut all_failed = true;
    for (provider, outcome) in outcomes {
        match outcome {
            Ok(items) => {
                all_failed = false;
                sources.extend(items);
            }
            Err(error) => {
                warnings.push(format!("{}: {}", super::provider_display_name(provider), error.message));
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    let sources = deduplicate_sources(sources);
    if sources.is_empty() {
        let code = if all_failed {
            first_error.as_ref().map(|error| error.code).unwrap_or(SearchErrorCode::ProviderUnavailable)
        } else {
            SearchErrorCode::NoResults
        };
        let message = if all_failed {
            "All configured search providers failed for this query"
        } else {
            "No configured search provider returned results for this query"
        };
        return QueryOutcome {
            query,
            sources: Vec::new(),
            error: Some(SearchError::new(code, message)),
            warnings,
        };
    }
    QueryOutcome { query, sources, error: None, warnings }
}

pub struct SearchRun {
    pub payload: Value,
    pub successful: usize,
}

/// 执行一次批量搜索
pub async fn run_search(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    queries: Vec<String>,
    limit: Option<usize>,
) -> Result<SearchRun, SearchError> {
    let queries: Vec<String> = queries.into_iter().map(|query| query.trim().to_string()).collect();
    if queries.iter().any(String::is_empty) {
        return Err(SearchError::new(SearchErrorCode::InvalidInput, "Query strings must not be empty"));
    }
    let queries = dedupe_strings(queries);

    let config = super::load();
    let max_global_sources = config.max_global_sources;
    let policy = LongQueryPolicy::parse(&config.long_query_policy);
    let timeout = config.timeouts.get(super::WEB_SEARCH_SERVICE_ID).copied().unwrap_or(30)
        .clamp(super::TIMEOUT_MIN_SECONDS, super::TIMEOUT_MAX_SECONDS);
    let mut sources = Vec::new();
    let mut skipped = Vec::new();
    let mut denied = false;
    // 一批请求只取一次配置与能力快照。账号引用失效时不改选其他账号。
    for provider in &config.selection.search {
        if !super::is_search_provider(provider) {
            skipped.push(format!("{provider}: 搜索提供商插件未安装或未启用"));
            continue;
        }
        let entry = config.providers.get(provider).cloned().unwrap_or_default();
        if !entry.enabled { continue; }
        if super::is_account_provider(provider) && !key_scope::allows_provider(scope, provider) {
            denied = true;
            skipped.push(format!("{}: 当前网关 Key 未获准使用该提供商", super::provider_display_name(provider)));
            continue;
        }
        match account_search::prepare(store, provider, &entry).await {
            Ok(source) => sources.push(source),
            Err(error) => skipped.push(format!("{}: {}", super::provider_display_name(provider), error.message)),
        }
    }
    if sources.is_empty() {
        return Err(SearchError::new(
            if denied { SearchErrorCode::PermissionDenied } else { SearchErrorCode::Configuration },
            if skipped.is_empty() { "没有已启用并配置好的搜索来源".into() } else { skipped.join("；") },
        ));
    }
    let active: Vec<String> = sources.iter().map(|source| source.provider().to_string()).collect();
    let outcomes = futures::future::join_all(
        queries.iter().cloned().map(|query| search_one_query(store, query, &sources, timeout, limit, policy, &skipped)),
    ).await;

    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut next_number = 1usize;
    let mut searches = Vec::new();
    let mut successful = 0usize;

    for mut item in outcomes {
        if let Some(error) = item.error {
            let mut entry = json!({
                "query": item.query,
                "results": [],
                "error": { "code": error.code.as_str(), "message": error.message },
            });
            if !item.warnings.is_empty() {
                entry["warnings"] = json!(item.warnings);
            }
            searches.push(entry);
            continue;
        }
        successful += 1;
        let mut results = Vec::new();
        let mut duplicates = Vec::new();
        let mut truncated = 0usize;
        for draft in item.sources {
            let key = web_source_dedup_key(&draft.url);
            let existing = if key.is_empty() { None } else { index.get(&key).copied() };
            if existing.is_some() {
                duplicates.push(draft);
            } else if next_number > max_global_sources {
                truncated += 1;
            } else {
                let number = next_number;
                next_number += 1;
                if !key.is_empty() {
                    index.insert(key, number);
                }
                results.push((number, draft));
            }
        }
        if truncated > 0 {
            item.warnings.push(format!("单次汇总来源已达 {max_global_sources} 条上限，已截断其余 {truncated} 条新结果"));
        }
        let mut entry = json!({
            "query": item.query,
            "results": results.iter().map(|(number, source)| source_json(*number, source)).collect::<Vec<_>>(),
        });
        if truncated > 0 {
            entry["truncatedCount"] = json!(truncated);
        }
        if !item.warnings.is_empty() {
            entry["warnings"] = json!(item.warnings);
        }
        if !duplicates.is_empty() {
            entry["duplicateResultsMergedIntoSources"] = Value::Array(
                duplicates
                    .iter()
                    .map(|source| {
                        json!({
                            "title": source.title,
                            "url": source.url,
                            "publishedDate": source.published_date,
                            "providers": source.providers,
                            "content": source.content,
                        })
                    })
                    .collect(),
            );
        }
        searches.push(entry);
    }

    Ok(SearchRun {
        payload: json!({
            "notice": SEARCH_NOTICE,
            "providers": active,
            "searches": searches,
        }),
        successful,
    })
}

pub struct FetchRun {
    pub payload: Value,
    pub successful: usize,
}

/// 执行一次批量抓取（同时支持内置 API Key 提供商与声明了 `fetch: true` 的账号型提供商插件）
pub async fn run_fetch(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    urls: Vec<String>,
) -> Result<FetchRun, SearchError> {
    let config = super::load();
    let provider = config.selection.fetch;
    let is_api_key = super::API_KEY_PROVIDERS.contains(&provider.as_str());
    let account_source = if is_api_key {
        if !super::configured_provider(&provider) {
            return Err(SearchError::new(
                SearchErrorCode::Configuration,
                format!(
                    "Configured fetch provider \"{provider}\" is not enabled or not configured with an API key"
                ),
            ));
        }
        None
    } else {
        if !super::is_fetch_provider(&provider) {
            return Err(SearchError::new(
                SearchErrorCode::Configuration,
                format!(
                    "{} 未安装、未启用或不支持账号网页抓取",
                    super::provider_display_name(&provider)
                ),
            ));
        }
        let entry = config.providers.get(&provider).cloned().unwrap_or_default();
        if !entry.enabled {
            return Err(SearchError::new(
                SearchErrorCode::Configuration,
                format!("网页抓取提供商 {} 未启用", super::provider_display_name(&provider)),
            ));
        }
        if !key_scope::allows_provider(scope, &provider) {
            return Err(SearchError::new(
                SearchErrorCode::PermissionDenied,
                format!(
                    "{}: 当前网关 Key 未获准使用该提供商",
                    super::provider_display_name(&provider)
                ),
            ));
        }
        Some(account_search::prepare_fetch(store, &provider, &entry).await?)
    };

    let (accepted, rejected) = normalize_fetch_urls(urls);
    if accepted.is_empty() {
        return Err(SearchError::new(
            SearchErrorCode::InvalidInput,
            "All provided URLs were rejected (only public http/https URLs are allowed)",
        ));
    }
    let normalized: Vec<String> = accepted.iter().map(|(_, normalized)| normalized.clone()).collect();
    let timeout = config
        .timeouts
        .get(super::WEB_SEARCH_SERVICE_ID)
        .copied()
        .unwrap_or(30)
        .clamp(super::TIMEOUT_MIN_SECONDS, super::TIMEOUT_MAX_SECONDS);
    let (pages, mut errors) = match account_source {
        Some(source) => source.fetch(store, &normalized, timeout).await?,
        None => providers::fetch(&provider, &normalized, timeout).await?,
    };
    let by_normalized: std::collections::HashMap<&str, &str> = accepted
        .iter()
        .map(|(input, normalized)| (normalized.as_str(), input.as_str()))
        .collect();
    let mut numbered = Vec::new();
    for page in pages {
        let number = numbered.len() + 1;
        let requested_url = by_normalized
            .get(page.requested_url.as_str())
            .or_else(|| by_normalized.get(page.url.as_str()))
            .map(|input| (*input).to_string())
            .unwrap_or_else(|| page.requested_url.clone());
        numbered.push(json!({
            "number": number,
            "requestedUrl": requested_url,
            "title": page.title,
            "url": page.url,
            "publishedDate": page.published_date,
            "providers": page.providers,
            "content": page.content,
        }));
    }
    for error in &mut errors {
        if let Some(input) = by_normalized.get(error.url.as_str()) {
            error.url = (*input).to_string();
        }
    }
    let mut payload = json!({
        "notice": FETCH_NOTICE,
        "provider": provider,
        "pages": numbered,
    });
    if !errors.is_empty() {
        payload["errors"] = Value::Array(
            errors
                .iter()
                .map(|error| {
                    json!({
                        "url": error.url,
                        "code": error.code.as_str(),
                        "message": error.message,
                    })
                })
                .collect(),
        );
    }
    if !rejected.is_empty() {
        payload["rejectedUrls"] = json!(rejected);
    }
    Ok(FetchRun { payload, successful: numbered.len() })
}
