use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::{db::Db, logging};

mod defaults;
mod network;
mod types;
use types::{image_url, Feed, CDN_ADVERTISEMENTS_URL, CDN_ORIGIN, MAX_FEED_BYTES, MAX_TTL_MS, WEBSITE_ORIGIN};

const CACHE_KEY: &str = "advertisementCache";
const DEFAULT_CLIENT_TTL_SECS: u64 = 300;
const RETRY_BACKOFF_SECONDS: &[u64] = &[15, 30, 60, 120, 300];

#[derive(Clone)]
pub struct AdvertisementCache {
    inner: Arc<Inner>,
}

struct Inner {
    db: Option<Db>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    cached: Option<Stored>,
    refresh_at: Option<Instant>,
    observed_at: Option<Instant>,
    server_observed: i64,
    retry_streak: u32,
    refreshing: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    feed: Feed,
    received_at: i64,
    server_received_at: i64,
    expires_at: i64,
}

impl AdvertisementCache {
    pub fn new(db: Option<Db>) -> Self {
        let cached = db
            .as_ref()
            .and_then(|db| {
                db.with(|conn| {
                    conn.query_row("SELECT value FROM kv WHERE key = ?1", [CACHE_KEY], |row| {
                        row.get::<_, String>(0)
                    })
                    .optional()
                    .ok()
                    .flatten()
                })
            })
            .flatten()
            .filter(|text| text.len() <= MAX_FEED_BYTES)
            .and_then(|text| serde_json::from_str::<Stored>(&text).ok())
            .filter(|stored| {
                stored.feed.validate().is_ok()
                    && stored.server_received_at >= stored.feed.server_time
            });
        let wall_now = logging::now_ms();
        let monotonic_now = Instant::now();
        let server_observed = cached
            .as_ref()
            .map(|stored| {
                let elapsed_wall = wall_now.saturating_sub(stored.received_at).max(0);
                stored.server_received_at.saturating_add(elapsed_wall)
            })
            .unwrap_or(0);
        Self {
            inner: Arc::new(Inner {
                db,
                state: Mutex::new(State {
                    cached,
                    observed_at: Some(monotonic_now),
                    server_observed,
                    ..State::default()
                }),
            }),
        }
    }

    pub fn warm_up(&self) {
        self.refresh_if_due();
    }

    pub fn snapshot(&self) -> Value {
        self.refresh_if_due();
        let Ok(state) = self.inner.state.lock() else {
            return defaults::snapshot(logging::now_ms(), DEFAULT_CLIENT_TTL_SECS);
        };
        let instant = Instant::now();
        let Some(stored) = state.cached.as_ref() else {
            return defaults::snapshot(logging::now_ms(), DEFAULT_CLIENT_TTL_SECS);
        };
        let server_now = state.server_observed.saturating_add(
            state
                .observed_at
                .map(|at| {
                    instant
                        .saturating_duration_since(at)
                        .as_millis()
                        .min(i64::MAX as u128) as i64
                })
                .unwrap_or(0),
        );
        let items: Vec<Value> = if stored.feed.enabled {
            stored
                .feed
                .items
                .iter()
                .filter(|ad| {
                    ad.starts_at.is_none_or(|at| at <= server_now)
                        && ad.ends_at.is_none_or(|at| at > server_now)
                })
                .map(|ad| {
                    let mut value = serde_json::to_value(ad).unwrap_or(Value::Null);
                    value["imageUrl"] = json!(image_url(&ad.image_url));
                    value["imageDarkUrl"] = json!(image_url(&ad.image_dark_url));
                    value
                })
                .collect()
        } else {
            Vec::new()
        };
        json!({
            "schemaVersion": 1,
            "revision": stored.feed.revision,
            "enabled": stored.feed.enabled,
            "serverTime": server_now,
            "expiresInSeconds": stored.feed.refresh_after_seconds.clamp(30, 3600),
            "items": items
        })
    }

    fn apply_fetch_result(&self, result: Result<Feed, String>, started: Instant) -> Option<Stored> {
        let Ok(mut state) = self.inner.state.lock() else {
            return None;
        };
        let mut accepted = None;
        let observed = Instant::now();
        match result {
            Ok(feed) => {
                let now = logging::now_ms();
                let elapsed = started.elapsed().as_millis().min(i64::MAX as u128) as i64;
                let lifetime = feed
                    .expires_at
                    .saturating_sub(feed.server_time)
                    .min(MAX_TTL_MS);
                let ttl = lifetime.saturating_sub(elapsed).max(0);
                let refresh = feed.refresh_after_seconds;
                let server_observed = feed.server_time.saturating_add(elapsed);
                let stored = Stored {
                    feed,
                    received_at: now,
                    server_received_at: server_observed,
                    expires_at: now.saturating_add(ttl),
                };
                state.observed_at = Some(observed);
                state.server_observed = server_observed;
                state.cached = Some(stored.clone());
                state.retry_streak = 0;
                state.refresh_at = Some(observed + Duration::from_secs(refresh));
                accepted = Some(stored);
            }
            Err(error) => {
                state.retry_streak = state.retry_streak.saturating_add(1);
                state.refresh_at = Some(observed + retry_delay(state.retry_streak));
                logging::verbose("[Advertisements]", &error);
            }
        }
        state.refreshing = false;
        accepted
    }

    fn refresh_if_due(&self) {
        let Ok(mut state) = self.inner.state.lock() else {
            return;
        };
        if state.refreshing || state.refresh_at.is_some_and(|at| at > Instant::now()) {
            return;
        }
        state.refreshing = true;
        drop(state);
        let cache = self.clone();
        crate::spawn_task(async move {
            let started = Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(24), fetch_feed())
                .await
                .map_err(|_| "官网广告配置请求超时".to_string())
                .and_then(|result| result);
            let accepted = cache.apply_fetch_result(result, started);
            if let (Some(stored), Some(db)) = (accepted, cache.inner.db.clone()) {
                if let Ok(text) = serde_json::to_string(&stored) {
                    let _ = tokio::task::spawn_blocking(move || db.with(|conn| {
                        conn.execute(
                            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                            [CACHE_KEY, &text],
                        )
                    })).await;
                }
            }
        });
    }
}

fn retry_delay(streak: u32) -> Duration {
    let idx = (streak as usize)
        .saturating_sub(1)
        .min(RETRY_BACKOFF_SECONDS.len() - 1);
    Duration::from_secs(RETRY_BACKOFF_SECONDS[idx])
}

fn header_server_time_ms(headers: &reqwest::header::HeaderMap) -> Option<i64> {
    let raw = headers.get(reqwest::header::DATE)?.to_str().ok()?.trim();
    chrono::DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

async fn fetch_feed_from(url: &str, expected_origin: &str, wrapped: bool) -> Result<Feed, String> {
    let mut response = network::request(url).await?;
    if !response.status().is_success()
        || response.url().origin().ascii_serialization() != expected_origin
    {
        return Err("官网广告服务不可用".into());
    }
    if !response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"))
    {
        return Err("官网广告响应不是 JSON".into());
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_FEED_BYTES as u64)
    {
        return Err("官网广告配置过大".into());
    }
    let server_header_ms = header_server_time_ms(response.headers());
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取官网广告配置失败")? {
        if bytes.len().saturating_add(chunk.len()) > MAX_FEED_BYTES {
            return Err("官网广告配置过大".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut feed: Feed = if wrapped {
        let envelope: Value = serde_json::from_slice(&bytes).map_err(|_| "官网广告配置格式无效")?;
        if envelope["success"] != true {
            return Err("官网广告服务返回失败".into());
        }
        serde_json::from_value(envelope["data"].clone()).map_err(|_| "官网广告配置格式无效")?
    } else {
        serde_json::from_slice(&bytes).map_err(|_| "官网广告配置格式无效")?
    };
    if !wrapped {
        if feed.server_time == 0 {
            feed.server_time = server_header_ms.unwrap_or_else(logging::now_ms);
        }
        if feed.expires_at == 0 {
            feed.expires_at = feed.server_time.saturating_add(MAX_TTL_MS);
        }
    }
    feed.validate()?;
    Ok(feed)
}

async fn fetch_with_budget(url: &str, expected_origin: &str, wrapped: bool) -> Result<Feed, String> {
    tokio::time::timeout(Duration::from_secs(10), fetch_feed_from(url, expected_origin, wrapped))
        .await
        .map_err(|_| "官网广告配置请求超时".to_string())?
}

async fn fetch_feed() -> Result<Feed, String> {
    match fetch_with_budget(CDN_ADVERTISEMENTS_URL, CDN_ORIGIN, false).await {
        Ok(feed) => Ok(feed),
        Err(error) => {
            logging::verbose("[Advertisements]", &format!("CDN 广告源读取失败，回退官网接口：{error}"));
            fetch_with_budget(&format!("{WEBSITE_ORIGIN}/api/advertisements"), WEBSITE_ORIGIN, true).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use types::{AdCopy, Advertisement};

    fn sample_ad(id: &str, starts_at: Option<i64>, ends_at: Option<i64>) -> Advertisement {
        let mut translations = BTreeMap::new();
        translations.insert(
            "zh-Hans".to_string(),
            AdCopy {
                title: format!("赞助 {id}"),
                description: "测试描述".to_string(),
                link_label: "去看看".to_string(),
                tags: vec![],
                note: String::new(),
            },
        );
        Advertisement {
            id: id.to_string(),
            category: "proxy".to_string(),
            preset_key: String::new(),
            order: 10,
            starts_at,
            ends_at,
            url: "https://example.com".to_string(),
            image_url: "/ad-assets/ipwo.png".to_string(),
            image_dark_url: String::new(),
            tone: "blue".to_string(),
            translations,
        }
    }

    fn sample_feed(enabled: bool, revision: u64, server_time: i64, items: Vec<Advertisement>) -> Feed {
        Feed {
            schema_version: 1,
            revision,
            server_time,
            generated_at: server_time,
            expires_at: server_time + 300_000,
            refresh_after_seconds: 120,
            enabled,
            items,
        }
    }

    fn temp_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&dir.path().join("ads.db")).expect("open db");
        (dir, db)
    }

    #[test]
    fn uncached_snapshot_shows_builtin_defaults() {
        let (_dir, db) = temp_db();
        let cache = AdvertisementCache::new(Some(db));
        cache.inner.state.lock().unwrap().refresh_at = Some(Instant::now() + Duration::from_secs(60));
        let snap = cache.snapshot();
        assert_eq!(snap["enabled"], true);
        assert_eq!(snap["isDefault"], true);
        let items = snap["items"].as_array().expect("items array");
        let ids: Vec<&str> = items.iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, vec!["beichen", "ipwo", "proxylane"]);
        assert_eq!(items[0]["imageUrl"], "assets/providers/beichen.png");
        assert_eq!(items[1]["imageUrl"], "assets/sponsors/ipwo.png");
    }

    #[test]
    fn expired_persisted_cache_stays_active_offline() {
        let (_dir, db) = temp_db();
        let old_time = logging::now_ms() - 24 * 60 * 60 * 1000;
        let stored = Stored {
            feed: sample_feed(true, 7, old_time, vec![sample_ad("custom-proxy", None, None)]),
            received_at: old_time,
            server_received_at: old_time,
            expires_at: old_time + 300_000,
        };
        let text = serde_json::to_string(&stored).unwrap();
        let _ = db.with(|conn| {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2)",
                [CACHE_KEY, &text],
            )
        });

        let cache = AdvertisementCache::new(Some(db));
        cache.inner.state.lock().unwrap().refresh_at = Some(Instant::now() + Duration::from_secs(60));
        let snap = cache.snapshot();
        assert_eq!(snap["enabled"], true);
        assert_eq!(snap["revision"], 7);
        assert!(snap.get("isDefault").is_none());
        let items = snap["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "custom-proxy");
    }

    #[test]
    fn explicit_disabled_state_persists_across_restart_and_fetch_errors() {
        let (_dir, db) = temp_db();
        let now = logging::now_ms();
        let cache = AdvertisementCache::new(Some(db.clone()));
        let disabled = sample_feed(false, 9, now, vec![]);
        let stored = cache
            .apply_fetch_result(Ok(disabled), Instant::now())
            .expect("stored disabled feed");
        let text = serde_json::to_string(&stored).unwrap();
        let _ = db.with(|conn| {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [CACHE_KEY, &text],
            )
        });

        let reopened = AdvertisementCache::new(Some(db));
        reopened.apply_fetch_result(Err("network error".into()), Instant::now());
        reopened.inner.state.lock().unwrap().refresh_at = Some(Instant::now() + Duration::from_secs(60));
        let snap = reopened.snapshot();
        assert_eq!(snap["enabled"], false);
        assert_eq!(snap["revision"], 9);
        assert!(snap["items"].as_array().unwrap().is_empty());

        reopened.apply_fetch_result(
            Ok(sample_feed(true, 10, now + 1000, vec![sample_ad("ipwo", None, None)])),
            Instant::now(),
        );
        let snap2 = reopened.snapshot();
        assert_eq!(snap2["enabled"], true);
        assert_eq!(snap2["revision"], 10);
        assert_eq!(snap2["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn time_bounded_items_still_filter_against_server_time() {
        let (_dir, db) = temp_db();
        let now = logging::now_ms();
        let cache = AdvertisementCache::new(Some(db));
        let feed = sample_feed(
            true,
            11,
            now,
            vec![
                sample_ad("active", None, None),
                sample_ad("ended", None, Some(now - 1000)),
                sample_ad("future", Some(now + 60_000), None),
            ],
        );
        cache.apply_fetch_result(Ok(feed), Instant::now());
        let snap = cache.snapshot();
        let ids: Vec<&str> = snap["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["active"]);
    }
}
