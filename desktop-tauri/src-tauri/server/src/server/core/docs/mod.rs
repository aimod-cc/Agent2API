use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::{db::Db, logging};

mod network;

const BUILTIN_MANIFEST_RAW: &str = include_str!("../../../../assets/docs/manifest.json");
const BUILTIN_ZH_CN_RAW: &str = include_str!("../../../../assets/docs/zh-CN.json");
const BUILTIN_EN_RAW: &str = include_str!("../../../../assets/docs/en.json");

const CACHE_KEY_PREFIX: &str = "docsBundleCache:v1:";
const SYNC_INTERVAL_SECS: u64 = 12 * 60 * 60;
const RETRY_BACKOFF_SECS: &[u64] = &[60, 300, 900, 3600];

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsPageItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub markdown: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsGroup {
    pub id: String,
    pub title: String,
    pub pages: Vec<DocsPageItem>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub groups: Vec<DocsGroup>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsBundle {
    pub schema_version: u32,
    pub locale: String,
    pub revision: String,
    pub updated_at: String,
    pub sections: Vec<DocsSection>,
}

impl DocsBundle {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || self.locale.trim().is_empty()
            || self.revision.trim().is_empty()
            || self.sections.is_empty()
            || self.sections.len() > 16
        {
            return Err("文档包格式无效".into());
        }
        let mut total_pages = 0usize;
        for section in &self.sections {
            if section.id.trim().is_empty() || section.title.trim().is_empty() {
                return Err("文档分区缺少标识或标题".into());
            }
            for group in &section.groups {
                for page in &group.pages {
                    total_pages += 1;
                    if total_pages > 200 || page.id.trim().is_empty() || page.title.trim().is_empty() {
                        return Err("文档条目超出上限或格式无效".into());
                    }
                }
            }
        }
        if total_pages == 0 {
            return Err("文档包内容为空".into());
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestLocaleEntry {
    revision: String,
    #[serde(default)]
    bytes: usize,
    #[serde(default)]
    updated_at: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DocsManifest {
    schema_version: u32,
    revision: String,
    updated_at: String,
    #[serde(default = "default_locale")]
    default_locale: String,
    #[serde(default)]
    locales: HashMap<String, ManifestLocaleEntry>,
}

fn default_locale() -> String {
    "en".to_string()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredBundle {
    bundle: DocsBundle,
    #[serde(default)]
    etag: Option<String>,
    synced_at: i64,
    checked_at: i64,
}

#[derive(Default)]
struct LocaleState {
    cached: Option<StoredBundle>,
    next_check_at: Option<Instant>,
    refreshing: bool,
    retry_streak: u32,
    checked_at: i64,
    last_error: String,
}

#[derive(Default)]
struct State {
    locales: HashMap<String, LocaleState>,
    manifest_etag: Option<String>,
    known_locales: Vec<String>,
}

struct BuiltinDocs {
    manifest: DocsManifest,
    zh_cn: DocsBundle,
    en: DocsBundle,
}

fn builtin_docs() -> &'static BuiltinDocs {
    static BUILTIN: OnceLock<BuiltinDocs> = OnceLock::new();
    BUILTIN.get_or_init(|| {
        let manifest = serde_json::from_str::<DocsManifest>(BUILTIN_MANIFEST_RAW)
            .expect("invalid builtin docs manifest.json");
        let zh_cn = serde_json::from_str::<DocsBundle>(BUILTIN_ZH_CN_RAW)
            .expect("invalid builtin docs zh-CN.json");
        let en = serde_json::from_str::<DocsBundle>(BUILTIN_EN_RAW)
            .expect("invalid builtin docs en.json");
        BuiltinDocs { manifest, zh_cn, en }
    })
}

pub fn normalize_locale(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.is_empty() || lower == "zh-cn" || lower == "zh-hans" || lower == "zh" {
        return "zh-CN".to_string();
    }
    if lower == "zh-hant" || lower == "zh-tw" || lower == "zh-hk" || lower == "zh-mo" {
        return "zh-Hant".to_string();
    }
    if lower == "pt-br" {
        return "pt-BR".to_string();
    }
    if matches!(lower.as_str(), "en" | "ja" | "ko") {
        return lower;
    }
    "en".to_string()
}

fn builtin_for(locale: &str) -> (&'static DocsBundle, bool) {
    let builtin = builtin_docs();
    if locale == "zh-CN" {
        (&builtin.zh_cn, false)
    } else if locale == "en" {
        (&builtin.en, false)
    } else {
        (&builtin.en, true)
    }
}

fn load_cached_from_db(db: &Option<Db>, locale: &str) -> Option<StoredBundle> {
    let key = format!("{CACHE_KEY_PREFIX}{locale}");
    let raw = db.as_ref().and_then(|db| {
        db.with(|conn| {
            conn.query_row("SELECT value FROM kv WHERE key = ?1", [&key], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .ok()
            .flatten()
        })
    })??;
    if raw.len() > network::MAX_DOCS_BYTES {
        return None;
    }
    let stored = serde_json::from_str::<StoredBundle>(&raw).ok()?;
    stored.bundle.validate().ok()?;
    Some(stored)
}

fn save_cached_to_db(db: &Option<Db>, locale: &str, stored: &StoredBundle) {
    let Some(db) = db.as_ref() else { return };
    let Ok(text) = serde_json::to_string(stored) else { return };
    let key = format!("{CACHE_KEY_PREFIX}{locale}");
    let _ = db.with(|conn| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, text],
        )
    });
}

#[derive(Clone)]
pub struct DocsCache {
    inner: Arc<Inner>,
}

struct Inner {
    db: Option<Db>,
    state: Mutex<State>,
}

impl DocsCache {
    pub fn new(db: Option<Db>) -> Self {
        let builtin = builtin_docs();
        let mut known: Vec<String> = builtin.manifest.locales.keys().cloned().collect();
        known.sort();
        let mut locales = HashMap::new();
        for code in ["zh-CN", "en", "zh-Hant", "ja", "ko", "pt-BR"] {
            if let Some(stored) = load_cached_from_db(&db, code) {
                locales.insert(
                    code.to_string(),
                    LocaleState {
                        checked_at: stored.checked_at,
                        cached: Some(stored),
                        ..LocaleState::default()
                    },
                );
            }
        }
        Self {
            inner: Arc::new(Inner {
                db,
                state: Mutex::new(State {
                    locales,
                    manifest_etag: None,
                    known_locales: known,
                }),
            }),
        }
    }

    pub fn warm_up(&self) {
        self.trigger_background_sync("zh-CN");
    }

    fn resolve_target_locale(&self, requested: &str) -> (String, bool) {
        let Ok(state) = self.inner.state.lock() else {
            return if requested == "zh-CN" {
                ("zh-CN".into(), false)
            } else {
                ("en".into(), requested != "en")
            };
        };
        if state.known_locales.iter().any(|item| item == requested) {
            return (requested.to_string(), false);
        }
        if requested == "zh-CN" {
            ("zh-CN".to_string(), false)
        } else {
            ("en".to_string(), requested != "en")
        }
    }

    pub fn snapshot(&self, raw_locale: Option<&str>) -> Value {
        let requested = normalize_locale(raw_locale);
        let (target_locale, fallback) = self.resolve_target_locale(&requested);
        self.refresh_if_due(&target_locale);
        self.build_snapshot(&requested, &target_locale, fallback)
    }

    fn build_snapshot(&self, requested: &str, target_locale: &str, fallback: bool) -> Value {
        let (builtin_bundle, _) = builtin_for(target_locale);
        let Ok(state) = self.inner.state.lock() else {
            return json!({
                "bundle": builtin_bundle,
                "meta": {
                    "requestedLocale": requested,
                    "resolvedLocale": builtin_bundle.locale,
                    "fallback": fallback,
                    "source": "builtin",
                    "revision": builtin_bundle.revision,
                    "updatedAt": builtin_bundle.updated_at,
                    "syncedAt": 0,
                    "checkedAt": 0,
                    "refreshing": false,
                    "lastError": "",
                }
            });
        };

        let entry = state.locales.get(target_locale);
        // 若内置版本更新（例如用户刚升级新版软件），自动优先使用内置文档，避免回退旧缓存。
        let use_cached = entry
            .and_then(|item| item.cached.as_ref())
            .filter(|stored| stored.bundle.updated_at >= builtin_bundle.updated_at);

        let (bundle, source, synced_at) = match use_cached {
            Some(stored) => (&stored.bundle, "remote", stored.synced_at),
            None => (builtin_bundle, "builtin", 0),
        };

        json!({
            "bundle": bundle,
            "meta": {
                "requestedLocale": requested,
                "resolvedLocale": bundle.locale,
                "fallback": fallback || bundle.locale != requested,
                "source": source,
                "revision": bundle.revision,
                "updatedAt": bundle.updated_at,
                "syncedAt": synced_at,
                "checkedAt": entry.map(|item| item.checked_at).unwrap_or(0),
                "refreshing": entry.map(|item| item.refreshing).unwrap_or(false),
                "lastError": entry.map(|item| item.last_error.as_str()).unwrap_or(""),
            }
        })
    }

    fn refresh_if_due(&self, target_locale: &str) {
        let now = Instant::now();
        let should_run = {
            let Ok(mut state) = self.inner.state.lock() else { return };
            let entry = state.locales.entry(target_locale.to_string()).or_default();
            if entry.refreshing {
                false
            } else if entry.next_check_at.is_some_and(|at| now < at) {
                false
            } else {
                entry.refreshing = true;
                true
            }
        };
        if !should_run {
            return;
        }
        let cache = self.clone();
        let locale = target_locale.to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = cache.perform_sync(&locale, false).await;
            });
        } else if let Ok(mut state) = self.inner.state.lock() {
            if let Some(entry) = state.locales.get_mut(target_locale) {
                entry.refreshing = false;
            }
        }
    }

    fn trigger_background_sync(&self, target_locale: &str) {
        self.refresh_if_due(target_locale);
    }

    pub async fn refresh_now(&self, raw_locale: Option<&str>) -> Value {
        let requested = normalize_locale(raw_locale);
        let (target_locale, fallback) = self.resolve_target_locale(&requested);
        {
            if let Ok(mut state) = self.inner.state.lock() {
                let entry = state.locales.entry(target_locale.clone()).or_default();
                entry.refreshing = true;
            }
        }
        let result = self.perform_sync(&target_locale, true).await;
        // 清单刷新后可能出现新的目标语言，重新解析一次。
        let (resolved_after, fallback_after) = self.resolve_target_locale(&requested);
        if resolved_after != target_locale {
            let _ = self.perform_sync(&resolved_after, true).await;
        }
        let mut snapshot = self.build_snapshot(&requested, &resolved_after, fallback || fallback_after);
        if let Value::Object(ref mut map) = snapshot {
            match result {
                Ok(updated) => {
                    map.insert("updated".into(), json!(updated));
                    map.insert(
                        "message".into(),
                        json!(if updated { "已从官网同步最新文档" } else { "当前文档已是最新版本" }),
                    );
                }
                Err(err) => {
                    map.insert("updated".into(), json!(false));
                    map.insert("error".into(), json!(err));
                }
            }
        }
        snapshot
    }

    async fn perform_sync(&self, locale: &str, manual: bool) -> Result<bool, String> {
        let base_url = network::docs_base_url();
        let manifest_url = format!("{base_url}/manifest.json");
        let (manifest_etag, current_revision, bundle_etag) = {
            let state = self.inner.state.lock().map_err(|_| "文档缓存状态锁异常".to_string())?;
            let (builtin_bundle, _) = builtin_for(locale);
            let cached = state.locales.get(locale).and_then(|e| e.cached.as_ref());
            let active_rev = cached
                .filter(|s| s.bundle.updated_at >= builtin_bundle.updated_at)
                .map(|s| s.bundle.revision.clone())
                .unwrap_or_else(|| builtin_bundle.revision.clone());
            (
                if manual { None } else { state.manifest_etag.clone() },
                active_rev,
                if manual { None } else { cached.and_then(|s| s.etag.clone()) },
            )
        };

        let sync_result: Result<bool, String> = async {
            let manifest_res = network::fetch_json(&manifest_url, manifest_etag.as_deref()).await?;
            let mut need_fetch_bundle = true;
            match manifest_res {
                network::FetchResult::NotModified => {
                    need_fetch_bundle = false;
                }
                network::FetchResult::Ok { body, etag } => {
                    let manifest = serde_json::from_str::<DocsManifest>(&body)
                        .map_err(|_| "官网文档清单解析失败".to_string())?;
                    if manifest.schema_version != 1 {
                        return Err(format!("不支持的文档协议版本 v{}", manifest.schema_version));
                    }
                    if let Ok(mut state) = self.inner.state.lock() {
                        state.manifest_etag = etag;
                        let mut locales: Vec<String> = manifest.locales.keys().cloned().collect();
                        locales.sort();
                        if !locales.is_empty() {
                            state.known_locales = locales;
                        }
                    }
                    if let Some(remote_meta) = manifest.locales.get(locale) {
                        if remote_meta.revision == current_revision {
                            need_fetch_bundle = false;
                        }
                    } else if let Some(fallback_meta) = manifest.locales.get(&manifest.default_locale) {
                        if fallback_meta.revision == current_revision {
                            need_fetch_bundle = false;
                        }
                    }
                }
            }

            if !need_fetch_bundle {
                return Ok(false);
            }

            let bundle_url = format!("{base_url}/{locale}.json");
            match network::fetch_json(&bundle_url, bundle_etag.as_deref()).await? {
                network::FetchResult::NotModified => Ok(false),
                network::FetchResult::Ok { body, etag } => {
                    let bundle = serde_json::from_str::<DocsBundle>(&body)
                        .map_err(|_| "官网文档包解析失败".to_string())?;
                    bundle.validate()?;
                    let now_ms = logging::now_ms();
                    let changed = bundle.revision != current_revision;
                    let stored = StoredBundle {
                        bundle,
                        etag,
                        synced_at: now_ms,
                        checked_at: now_ms,
                    };
                    save_cached_to_db(&self.inner.db, locale, &stored);
                    if let Ok(mut state) = self.inner.state.lock() {
                        let entry = state.locales.entry(locale.to_string()).or_default();
                        entry.cached = Some(stored);
                    }
                    Ok(changed)
                }
            }
        }
        .await;

        let now_ms = logging::now_ms();
        let now_instant = Instant::now();
        if let Ok(mut state) = self.inner.state.lock() {
            let entry = state.locales.entry(locale.to_string()).or_default();
            entry.refreshing = false;
            entry.checked_at = now_ms;
            match &sync_result {
                Ok(updated) => {
                    entry.retry_streak = 0;
                    entry.last_error.clear();
                    entry.next_check_at = Some(now_instant + Duration::from_secs(SYNC_INTERVAL_SECS));
                    if let Some(ref mut cached) = entry.cached {
                        cached.checked_at = now_ms;
                    }
                    if *updated {
                        logging::log("[Docs]", &format!("已从官网同步 {locale} 最新文档"));
                    }
                }
                Err(err) => {
                    let idx = (entry.retry_streak as usize).min(RETRY_BACKOFF_SECS.len() - 1);
                    entry.retry_streak = entry.retry_streak.saturating_add(1);
                    entry.last_error = err.clone();
                    entry.next_check_at = Some(now_instant + Duration::from_secs(RETRY_BACKOFF_SECS[idx]));
                    logging::verbose("[Docs]", &format!("同步 {locale} 文档失败：{err}"));
                }
            }
        }
        sync_result
    }
}
