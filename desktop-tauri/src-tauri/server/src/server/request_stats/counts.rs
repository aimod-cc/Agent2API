use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::record::SummaryMode;
use super::sql::{self, FilterPlan};

const MAX_QUERIES: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Version {
    pub requests: u64,
    pub database: u64,
    pub external: i64,
}

#[derive(Default)]
struct Cached {
    version: Option<Version>,
    checked_at: Option<Instant>,
    total: Option<usize>,
    queries: VecDeque<(FilterPlan, (usize, usize))>,
    summaries: VecDeque<(FilterPlan, SummaryMode, sql::FilteredSummary)>,
}

#[derive(Default)]
pub(super) struct CountsCache(Mutex<Cached>);

fn refresh_if_stale(cache: &mut Cached, version: Version) {
    if cache.version != Some(version)
        || cache.checked_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(30))
    {
        *cache = Cached {
            version: Some(version),
            checked_at: Some(Instant::now()),
            ..Default::default()
        };
    }
}

fn ensure_total(conn: &Connection, cache: &mut Cached) -> rusqlite::Result<usize> {
    match cache.total {
        Some(total) => Ok(total),
        None => {
            let total = sql::count_all(conn)?;
            cache.total = Some(total);
            Ok(total)
        }
    }
}

impl CountsCache {
    pub fn read_total(&self, conn: &Connection, version: Version) -> rusqlite::Result<usize> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        ensure_total(conn, &mut cache)
    }

    pub fn read(&self, conn: &Connection, version: Version, plan: &FilterPlan) -> rusqlite::Result<(usize, usize, usize)> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        let total = ensure_total(conn, &mut cache)?;
        if let Some((_, (matched, running))) = cache.queries.iter().find(|(query, _)| query == plan) {
            return Ok((total, *matched, *running));
        }
        let (matched, running) = sql::filtered_counts(conn, plan, total)?;
        if cache.queries.len() >= MAX_QUERIES { cache.queries.pop_front(); }
        cache.queries.push_back((plan.clone(), (matched, running)));
        Ok((total, matched, running))
    }

    pub fn read_matching(&self, conn: &Connection, version: Version, plan: &FilterPlan) -> rusqlite::Result<(usize, usize)> {
        let mut cache = self.0.lock().unwrap_or_else(|error| error.into_inner());
        refresh_if_stale(&mut cache, version);
        if let Some((_, (matched, running))) = cache.queries.iter().find(|(query, _)| query == plan) {
            return Ok((*matched, *running));
        }
        let (matched, running) = if let Some(total) = cache.total.filter(|_| plan.is_empty()) {
            sql::filtered_counts(conn, plan, total)?
        } else {
            sql::filtered_matching_counts(conn, plan)?
        };
        if plan.is_empty() && cache.total.is_none() {
            cache.total = Some(matched);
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
