use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::logging;

use super::{assert_downloadable, website, UpdateError};

pub const DIGEST_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub const DIGEST_FETCH_TIMEOUT_MS: u64 = 30_000;
const MAX_CACHED_DIGESTS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DigestKey {
    repository: String,
    tag: String,
    name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAssetDigest {
    pub tag: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
struct TrustedDigest {
    value: String,
    size: u64,
    until: i64,
}

#[derive(Default)]
pub struct DigestStore {
    entries: HashMap<DigestKey, TrustedDigest>,
}

impl DigestStore {
    fn prune(&mut self, now_ms: i64) {
        self.entries.retain(|_, digest| digest.until > now_ms);
        if self.entries.len() <= MAX_CACHED_DIGESTS {
            return;
        }
        let mut by_expiry: Vec<(DigestKey, i64)> = self
            .entries
            .iter()
            .map(|(key, digest)| (key.clone(), digest.until))
            .collect();
        by_expiry.sort_by_key(|(_, until)| *until);
        let remove_count = self.entries.len().saturating_sub(MAX_CACHED_DIGESTS);
        for (key, _) in by_expiry.into_iter().take(remove_count) {
            self.entries.remove(&key);
        }
    }

    pub fn remember_release(
        &mut self,
        payload: &Value,
        repository: &str,
        now_ms: i64,
    ) -> Vec<ReleaseAssetDigest> {
        let Some(tag) = payload.get("tag_name").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some(assets) = payload.get("assets").and_then(Value::as_array) else {
            return Vec::new();
        };
        self.prune(now_ms);
        let mut extracted = Vec::new();
        for asset in assets {
            let Some(url) = asset.get("browser_download_url").and_then(Value::as_str) else {
                continue;
            };
            let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(target) = website::parse_installer_url(url) else {
                continue;
            };
            if target.repository != repository || target.tag != tag || target.name != name {
                continue;
            }
            let size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
            if size == 0 || size > super::MAX_INSTALLER_BYTES {
                continue;
            }
            let Some(hash) = asset
                .get("digest")
                .and_then(Value::as_str)
                .and_then(parse_digest)
            else {
                continue;
            };
            if target
                .cdn_sha256
                .as_deref()
                .is_some_and(|path_hash| path_hash != hash)
            {
                continue;
            }
            self.entries.insert(
                DigestKey {
                    repository: repository.to_string(),
                    tag: tag.to_string(),
                    name: name.to_string(),
                },
                TrustedDigest {
                    value: hash.clone(),
                    size,
                    until: now_ms.saturating_add(DIGEST_TTL_MS),
                },
            );
            extracted.push(ReleaseAssetDigest {
                tag: tag.to_string(),
                name: name.to_string(),
                sha256: hash,
                size,
            });
        }
        self.prune(now_ms);
        extracted
    }

    pub fn restore_digests(
        &mut self,
        repository: &str,
        items: &[ReleaseAssetDigest],
        now_ms: i64,
    ) {
        if repository.is_empty() || items.is_empty() {
            return;
        }
        self.prune(now_ms);
        for item in items {
            let hash = item.sha256.trim();
            if item.tag.is_empty()
                || item.name.is_empty()
                || item.size == 0
                || item.size > super::MAX_INSTALLER_BYTES
                || hash.len() != 64
                || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                continue;
            }
            let key = DigestKey {
                repository: repository.to_string(),
                tag: item.tag.clone(),
                name: item.name.clone(),
            };
            if self
                .entries
                .get(&key)
                .is_some_and(|existing| existing.until > now_ms)
            {
                continue;
            }
            self.entries.insert(
                key,
                TrustedDigest {
                    value: hash.to_ascii_lowercase(),
                    size: item.size,
                    until: now_ms.saturating_add(DIGEST_TTL_MS),
                },
            );
        }
        self.prune(now_ms);
    }

    pub fn get_for_target(
        &self,
        target: &website::InstallerTarget,
        now_ms: i64,
    ) -> Option<(String, u64)> {
        let key = DigestKey {
            repository: target.repository.clone(),
            tag: target.tag.clone(),
            name: target.name.clone(),
        };
        let digest = self.entries.get(&key).filter(|entry| entry.until > now_ms)?;
        if target
            .cdn_sha256
            .as_deref()
            .is_some_and(|path_hash| path_hash != digest.value)
        {
            return None;
        }
        Some((digest.value.clone(), digest.size))
    }

    pub fn get_for_url(&self, value: &str, now_ms: i64) -> Option<(String, u64)> {
        let target = website::parse_installer_url(value)?;
        self.get_for_target(&target, now_ms)
    }
}

fn digests() -> &'static Mutex<DigestStore> {
    static CACHE: OnceLock<Mutex<DigestStore>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DigestStore::default()))
}

pub fn parse_digest(value: &str) -> Option<String> {
    let hash = value.strip_prefix("sha256:")?;
    (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

pub fn remember_website_release(payload: &Value, repository: &str) -> Vec<ReleaseAssetDigest> {
    let now = logging::now_ms();
    match digests().lock() {
        Ok(mut cache) => cache.remember_release(payload, repository, now),
        Err(poisoned) => poisoned.into_inner().remember_release(payload, repository, now),
    }
}

pub fn restore_website_digests(repository: &str, items: &[ReleaseAssetDigest]) {
    let now = logging::now_ms();
    match digests().lock() {
        Ok(mut cache) => cache.restore_digests(repository, items, now),
        Err(poisoned) => poisoned.into_inner().restore_digests(repository, items, now),
    }
}

pub fn cached_for_url(value: &str) -> Option<(String, u64)> {
    let now = logging::now_ms();
    match digests().lock() {
        Ok(cache) => cache.get_for_url(value, now),
        Err(poisoned) => poisoned.into_inner().get_for_url(value, now),
    }
}

fn cached_for_target(target: &website::InstallerTarget) -> Option<(String, u64)> {
    let now = logging::now_ms();
    match digests().lock() {
        Ok(cache) => cache.get_for_target(target, now),
        Err(poisoned) => poisoned.into_inner().get_for_target(target, now),
    }
}

pub async fn trusted_digest(value: &str) -> Option<(String, u64)> {
    let target = website::parse_installer_url(value)?;
    if let Some(digest) = cached_for_target(&target) {
        return Some(digest);
    }
    if let Ok(feed) = website::fetch_json(website::CDN_RELEASES_URL, DIGEST_FETCH_TIMEOUT_MS).await {
        if feed.status.is_success()
            && feed.value.get("repository").and_then(Value::as_str) == Some(target.repository.as_str())
        {
            if let Some(releases) = feed.value.get("releases").and_then(Value::as_array) {
                for release in releases {
                    remember_website_release(release, &target.repository);
                }
                if let Some(digest) = cached_for_target(&target) {
                    return Some(digest);
                }
            }
        }
    }
    let endpoint = website::release_tag_api_url(&target.repository, &target.tag);
    let response = website::fetch_json(&endpoint, DIGEST_FETCH_TIMEOUT_MS).await.ok()?;
    if !response.status.is_success() {
        return None;
    }
    remember_website_release(&response.value, &target.repository);
    cached_for_target(&target)
}

pub async fn download_plan(value: &str) -> Result<Value, UpdateError> {
    assert_downloadable(value)?;
    let (sha256, size) = trusted_digest(value)
        .await
        .ok_or_else(|| UpdateError::new("未取得官网安装包校验值，已拒绝下载，请重新检查更新"))?;
    // 旧版（如 v3.4.2 Android）读取 urls 数组，新版读取 url；同时保留两字段以保证向后兼容。
    Ok(json!({ "url": value, "urls": [value], "sha256": sha256, "size": size }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn download_plan_includes_url_and_legacy_urls_array() {
        let repository = "Agent2Builder/agent2api-releases";
        let tag = "v3.5.0-test-compat";
        let name = "Agent2API_3.5.0-test-compat_android.apk";
        let url = format!("https://agent2api.dev/downloads/{repository}/{tag}/{name}");
        let hex_hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let payload = json!({
            "tag_name": tag,
            "assets": [{
                "name": name,
                "browser_download_url": url,
                "size": 1024_u64,
                "digest": format!("sha256:{hex_hash}"),
            }],
        });

        remember_website_release(&payload, repository);
        let plan = download_plan(&url)
            .await
            .expect("cached release digest should produce download plan");

        assert_eq!(plan["url"], json!(url));
        assert_eq!(plan["urls"], json!([url]));
        assert_eq!(plan["sha256"], json!(hex_hash));
        assert_eq!(plan["size"], json!(1024_u64));
    }

    #[test]
    fn store_matches_between_cdn_and_website_urls_for_same_release_asset() {
        let repository = "Agent2Builder/agent2api-releases";
        let tag = "v3.6.10";
        let name = "Agent2API_3.6.10_x64-setup.exe";
        let hash = "b3992422bdf545d629f9cb43ea943b605f87eb12e0185375de946ec58bf5d26f";
        let cdn_url = format!(
            "https://cdn.agent2api.dev/agent2api/installers/{repository}/{tag}/{hash}/{name}"
        );
        let site_url = format!("https://agent2api.dev/downloads/{repository}/{tag}/{name}");

        let mut store = DigestStore::default();
        let api_payload = json!({
            "tag_name": tag,
            "assets": [{
                "name": name,
                "browser_download_url": site_url,
                "size": 25_098_219_u64,
                "digest": format!("sha256:{hash}"),
            }],
        });
        let extracted = store.remember_release(&api_payload, repository, 1_000);
        assert_eq!(extracted.len(), 1);
        assert_eq!(
            store.get_for_url(&cdn_url, 2_000),
            Some((hash.to_string(), 25_098_219))
        );
        assert_eq!(
            store.get_for_url(&site_url, 2_000),
            Some((hash.to_string(), 25_098_219))
        );

        let tampered_cdn = format!(
            "https://cdn.agent2api.dev/agent2api/installers/{repository}/{tag}/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/{name}"
        );
        assert_eq!(store.get_for_url(&tampered_cdn, 2_000), None);
    }

    #[test]
    fn store_restores_persisted_digests_without_overwriting_fresh_entries() {
        let repository = "Agent2Builder/agent2api-releases";
        let tag = "v3.6.11-beta.1";
        let name = "Agent2API_3.6.11-beta.1_x64-setup.exe";
        let fresh_hash = "284303e9fb5679f5da090ab22972e043d25f3d9ff4a31d8a6de524002424f1f3";
        let old_hash = "1111111111111111111111111111111111111111111111111111111111111111";
        let cdn_url = format!(
            "https://cdn.agent2api.dev/agent2api/installers/{repository}/{tag}/{fresh_hash}/{name}"
        );

        let mut store = DigestStore::default();
        store.restore_digests(
            repository,
            &[ReleaseAssetDigest {
                tag: tag.to_string(),
                name: name.to_string(),
                sha256: fresh_hash.to_string(),
                size: 25_205_898,
            }],
            1_000,
        );
        assert_eq!(
            store.get_for_url(&cdn_url, 1_000 + 20 * 60 * 60 * 1000),
            Some((fresh_hash.to_string(), 25_205_898))
        );

        store.restore_digests(
            repository,
            &[ReleaseAssetDigest {
                tag: tag.to_string(),
                name: name.to_string(),
                sha256: old_hash.to_string(),
                size: 123,
            }],
            2_000,
        );
        assert_eq!(
            store.get_for_url(&cdn_url, 2_000),
            Some((fresh_hash.to_string(), 25_205_898))
        );
    }
}
