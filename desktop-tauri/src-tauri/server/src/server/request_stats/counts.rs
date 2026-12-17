use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::record::SummaryMode;
use super::sql::{self, FilterPlan};

const MAX_QUERIES: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(30);
/// 超过该行数后，全表总条数在 30 秒窗内跨普通请求写入复用（清理/裁剪/外部改库仍立即失效），
/// 避免高流量下每来一条请求都在全局库锁内重扫全表；小库（含单测）始终保持逐条精确。
const LARGE_TOTAL_CACHE_THRESHOLD: usize = 1_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Version {
    pub requests: u64,
    pub database: u64,
    pub external: i64,
}

#[derive(Clone, Copy)]
struct CachedTotal {
    value: usize,
    database: u64,
    external: i64,
    requests: u64,
    checked_at: Instant,
}

#[derive(Default)]
struct Cached {
    version: Option<Version>,
    checked_at: Option<Instant>,
    total: Option<CachedTotal>,
    queries: VecDeque<(FilterPlan, (usize, usize))>,
    summaries: VecDeque<(FilterPlan, SummaryMode, sql::FilteredSummary)>,
}

#[derive(Default)]
pub(super) struct CountsCache(Mutex<Cached>);

fn refresh_if_stale(cache: &mut Cached, version: Version) {
    if cache.version != Some(version)
        || cache.checked_at.is_none_or(|at| at.elapsed() >= CACHE_TTL)
    {
        let retained_total = cache.total.filter(|saved| {
            saved.value >= LARGE_TOTAL_CACHE_THRESHOLD
                && saved.database == version.database
                && saved.external == version.external
                && saved.checked_at.elapsed() < CACHE_TTL
        });
        *cache = Cached {
            version: Some(version),
            checked_at: Some(Instant::now()),
            total: retained_total,
            ..Default::default()
        };
    }
}

fn ensure_total(conn: &Connection, cache: &mut Cached, version: Version) -> rusqlite::Result<usize> {
    if let Some(saved) = cache.total {
        let same_store = saved.database == version.database && saved.external == version.external;
        if same_store
            && saved.checked_at.elapsed() < CACHE_TTL
            && (saved.requests == version.requests || saved.value >= LARGE_TOTAL_CACHE_THRESHOLD)
        {
            return Ok(saved.value);
        }
    }
    let value = sql::count_all(conn)?;
    cache.total = Some(CachedTotal {
        value,
        database: version.database,
        external: version.external,
        requests: version.requests,
        checked_at: Instant::now(),
    });
    Ok(value)
}

impl CountsCache {
    pub fn invalidate(&self) {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        *cache = Cached::default();
    }

    pub fn read_total(&self, conn: &Connection, version: Version) -> rusqlite::Result<usize> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        ensure_total(conn, &mut cache, version)
    }

    pub fn read(&self, conn: &Connection, version: Version, plan: &FilterPlan) -> rusqlite::Result<(usize, usize, usize)> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        let total = ensure_total(conn, &mut cache, version)?;
        if let Some((_, (matched, running))) = cache.queries.iter().find(|(query, _)| query == plan) {
            return Ok((total.max(*matched), *matched, *running));
        }
        let (matched, running) = sql::filtered_counts(conn, plan, total)?;
        if cache.queries.len() >= MAX_QUERIES { cache.queries.pop_front(); }
        cache.queries.push_back((plan.clone(), (matched, running)));
        Ok((total.max(matched), matched, running))
    }

    pub fn read_matching(&self, conn: &Connection, version: Version, plan: &FilterPlan) -> rusqlite::Result<(usize, usize)> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        if let Some((_, (matched, running))) = cache.queries.iter().find(|(query, _)| query == plan) {
            return Ok((*matched, *running));
        }
        let (matched, running) = if let Some(saved) = cache.total.filter(|saved| plan.is_empty() && saved.requests == version.requests) {
            sql::filtered_counts(conn, plan, saved.value)?
        } else {
            sql::filtered_matching_counts(conn, plan)?
        };
        if plan.is_empty() && cache.total.is_none() {
            cache.total = Some(CachedTotal {
                value: matched,
                database: version.database,
                external: version.external,
                requests: version.requests,
                checked_at: Instant::now(),
            });
        }
        if cache.queries.len() >= MAX_QUERIES { cache.queries.pop_front(); }
        cache.queries.push_back((plan.clone(), (matched, running)));
        Ok((matched, running))
    }

    pub fn read_summary(
        &self,
        conn: &Connection,
        version: Version,
        plan: &FilterPlan,
        mode: SummaryMode,
    ) -> rusqlite::Result<sql::FilteredSummary> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        if let Some((_, _, summary)) = cache
            .summaries
            .iter()
            .find(|(query, cached_mode, _)| query == plan && (*cached_mode == mode || *cached_mode == SummaryMode::Full))
        {
            return Ok(*summary);
        }
        let summary = match mode {
            SummaryMode::Facets => sql::filtered_facets_summary(conn, plan)?,
            SummaryMode::Full | SummaryMode::None => sql::filtered_summary(conn, plan)?,
        };
        if cache.summaries.len() >= MAX_QUERIES { cache.summaries.pop_front(); }
        cache.summaries.push_back((plan.clone(), mode, summary));
        Ok(summary)
    }
}
