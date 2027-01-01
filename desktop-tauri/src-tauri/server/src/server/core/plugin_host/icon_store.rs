//! 插件包与商店图标的内存内容寻址缓存：
//! 1. 将过大的栅格图标统一缩放到 96px 以内，降低内联与磁盘体积；
//! 2. 为新客户端（`icons=url`）提供 `/plugins/pack-icons/{sha256}.{ext}` 静态直链，
//!    不再在 `/api/plugins` JSON 中反复传输不可压缩的 Base64 图片；
//! 3. 仅按严格内容摘要查内存表，不接受任意磁盘路径。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// 栅格图标超过此阈值且尺寸大于 [`ICON_MAX_EDGE`] 时在内存中缩放，避免把
/// 几百 KB 的 256/512px 原图反复内联进 JSON 或写进数据库。
const ICON_SHRINK_THRESHOLD_BYTES: usize = 8 * 1024;
/// 面板图标最大渲染尺寸为 44~48px（2x 屏 96px），96px 兼顾清晰度与体积。
const ICON_MAX_EDGE: u32 = 96;
/// 允许缓存的单张图标最大字节数（2 MiB）。
const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
/// 内容寻址图标缓存上限（条目数与总字节数）。
const MAX_STORE_ENTRIES: usize = 512;
const MAX_STORE_BYTES: usize = 16 * 1024 * 1024;
/// Data URI 处理结果备忘表上限，避免重复 base64 解码与缩放。
const MAX_MEMO_ENTRIES: usize = 512;
/// 缓存未命中时的最小预热间隔（进程重启后兼容浏览器已有缓存 URL）。
const WARM_COOLDOWN: Duration = Duration::from_secs(10);

struct CachedIcon {
    bytes: Arc<[u8]>,
    mime: &'static str,
}

#[derive(Default)]
struct StoreState {
    entries: HashMap<String, CachedIcon>,
    order: VecDeque<String>,
    total_bytes: usize,
    last_warm: Option<Instant>,
}

#[derive(Default)]
struct DataUriMemo {
    /// 原始 data URI 的 SHA-256 -> 缩放后的 compact data URI
    shrunk: HashMap<[u8; 32], String>,
    /// 原始 data URI 的 SHA-256 -> `/plugins/pack-icons/{sha256}.{ext}`
    urls: HashMap<[u8; 32], String>,
}

fn store() -> &'static Mutex<StoreState> {
    static STORE: OnceLock<Mutex<StoreState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(StoreState::default()))
}

fn memo() -> &'static Mutex<DataUriMemo> {
    static MEMO: OnceLock<Mutex<DataUriMemo>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(DataUriMemo::default()))
}

/// 将过大的栅格图标在内存中按比例缩放到不超过 [`ICON_MAX_EDGE`]，仅在体积变小时采用。
pub(crate) fn shrink_raster_icon(mime: &'static str, bytes: Vec<u8>) -> (&'static str, Vec<u8>) {
    if mime == "image/svg+xml" || bytes.len() <= ICON_SHRINK_THRESHOLD_BYTES {
        return (mime, bytes);
    }
    let Ok(image) = image::load_from_memory(&bytes) else {
        return (mime, bytes);
    };
    if image.width() <= ICON_MAX_EDGE && image.height() <= ICON_MAX_EDGE {
        return (mime, bytes);
    }
    let resized = image.resize(
        ICON_MAX_EDGE,
        ICON_MAX_EDGE,
        image::imageops::FilterType::Lanczos3,
    );
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    if resized
        .write_to(&mut cursor, image::ImageFormat::Png)
        .is_ok()
        && !out.is_empty()
        && out.len() < bytes.len()
    {
        ("image/png", out)
    } else {
        (mime, bytes)
    }
}

fn mime_ext(mime: &str) -> Option<(&'static str, &'static str)> {
    match mime {
        "image/png" => Some(("image/png", "png")),
        "image/jpeg" => Some(("image/jpeg", "jpg")),
        "image/webp" => Some(("image/webp", "webp")),
        "image/svg+xml" => Some(("image/svg+xml", "svg")),
        _ => None,
    }
}

fn parse_data_uri(value: &str) -> Option<(&'static str, Vec<u8>)> {
    let rest = value.strip_prefix("data:")?;
    let (header, encoded) = rest.split_once(";base64,")?;
    let (mime, _) = mime_ext(header)?;
    if encoded.len() > (MAX_ICON_BYTES + 2) / 3 * 4 + 16 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    Some((mime, bytes))
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_filename(file: &str) -> bool {
    let Some((digest, ext)) = file.split_once('.') else {
        return false;
    };
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        && matches!(ext, "png" | "jpg" | "webp" | "svg")
}

fn insert_bytes(mime: &'static str, bytes: Vec<u8>) -> Option<String> {
    let (canonical_mime, ext) = mime_ext(mime)?;
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let file = format!("{}.{ext}", hex_digest(&bytes));
    let url = format!("/plugins/pack-icons/{file}");
    let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
    if guard.entries.contains_key(&file) {
        return Some(url);
    }
    let len = bytes.len();
    while (guard.entries.len() >= MAX_STORE_ENTRIES || guard.total_bytes + len > MAX_STORE_BYTES)
        && !guard.order.is_empty()
    {
        if let Some(oldest) = guard.order.pop_front() {
            if let Some(removed) = guard.entries.remove(&oldest) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
    }
    guard.total_bytes += len;
    guard.order.push_back(file.clone());
    guard.entries.insert(
        file,
        CachedIcon {
            bytes: Arc::from(bytes),
            mime: canonical_mime,
        },
    );
    Some(url)
}

/// 压缩过大或旧缓存遗留的 `data:image/...` 图标；结果按原串哈希备忘，避免重复编解码。
pub(crate) fn shrink_data_uri(value: &str) -> String {
    if value.len() <= ICON_SHRINK_THRESHOLD_BYTES * 4 / 3 + 64
        || !value.starts_with("data:image/")
        || value.starts_with("data:image/svg+xml;")
    {
        return value.to_string();
    }
    let key = sha256_bytes(value.as_bytes());
    if let Some(cached) = memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shrunk
        .get(&key)
        .cloned()
    {
        return cached;
    }
    let compact = match parse_data_uri(value) {
        Some((mime, bytes)) => {
            let orig_len = bytes.len();
            let (next_mime, next_bytes) = shrink_raster_icon(mime, bytes);
            if next_bytes.len() < orig_len {
                let encoded = base64::engine::general_purpose::STANDARD.encode(&next_bytes);
                format!("data:{next_mime};base64,{encoded}")
            } else {
                value.to_string()
            }
        }
        None => value.to_string(),
    };
    let mut guard = memo().lock().unwrap_or_else(|e| e.into_inner());
    if guard.shrunk.len() >= MAX_MEMO_ENTRIES {
        guard.shrunk.clear();
    }
    guard.shrunk.insert(key, compact.clone());
    compact
}

/// 将 `data:image/...` 注册进内存图标缓存并返回 `/plugins/pack-icons/{sha256}.{ext}`。
pub(crate) fn url_from_data_uri(value: &str) -> Option<String> {
    if !value.starts_with("data:image/") {
        return None;
    }
    let key = sha256_bytes(value.as_bytes());
    if let Some(url) = memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .urls
        .get(&key)
        .cloned()
    {
        // 若缓存被淘汰过则重新写入，避免返回已失效的 URL。
        let file = url.strip_prefix("/plugins/pack-icons/").unwrap_or("");
        if store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(file)
        {
            return Some(url);
        }
    }
    let (mime, bytes) = parse_data_uri(value)?;
    let (mime, bytes) = shrink_raster_icon(mime, bytes);
    let url = insert_bytes(mime, bytes)?;
    let mut guard = memo().lock().unwrap_or_else(|e| e.into_inner());
    if guard.urls.len() >= MAX_MEMO_ENTRIES {
        guard.urls.clear();
    }
    guard.urls.insert(key, url.clone());
    Some(url)
}

/// 将 JSON 中的 `icon` 字段（若为内联 data URI）就地改写为缓存直链。
pub(crate) fn rewrite_icon_field(field: &mut Value) {
    let Some(raw) = field.as_str() else {
        return;
    };
    if let Some(url) = url_from_data_uri(raw) {
        *field = Value::String(url);
    }
}

/// 将插件对象数组中每一项的 `icon` 字段就地改写为缓存直链。
pub(crate) fn rewrite_items_icons(items: &mut [Value]) {
    for item in items {
        if let Some(field) = item.get_mut("icon") {
            rewrite_icon_field(field);
        }
    }
}

fn lookup_cached(file: &str) -> Option<(Arc<[u8]>, &'static str)> {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entries
        .get(file)
        .map(|item| (Arc::clone(&item.bytes), item.mime))
}

fn warm_from_known_sources() {
    {
        let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if guard
            .last_warm
            .is_some_and(|prev| now.duration_since(prev) < WARM_COOLDOWN)
        {
            return;
        }
        guard.last_warm = Some(now);
    }
    for pack in super::list_packs() {
        if let Some(icon) = pack.icon.as_deref() {
            let _ = url_from_data_uri(icon);
        }
    }
    let states = crate::server::core::task_state::read_all_shared().unwrap_or_default();
    let catalog = super::catalog::snapshot_with_states(&states);
    if let Some(items) = catalog["plugins"].as_array() {
        for item in items {
            if let Some(icon) = item["icon"].as_str() {
                let _ = url_from_data_uri(icon);
            }
        }
    }
    let community = super::third_party::catalog::community_snapshot_with_states(&states);
    if let Some(items) = community["plugins"].as_array() {
        for item in items {
            if let Some(icon) = item["icon"].as_str() {
                let _ = url_from_data_uri(icon);
            }
        }
    }
    let custom = super::third_party::catalog::custom_sources_snapshot_with_states(&states);
    if let Some(sources) = custom.as_array() {
        for source in sources {
            if let Some(items) = source["plugins"].as_array() {
                for item in items {
                    if let Some(icon) = item["icon"].as_str() {
                        let _ = url_from_data_uri(icon);
                    }
                }
            }
        }
    }
}

/// 校验 provider_id：非空、长度 ≤ 64、仅允许 ASCII 小写字母、数字、`-`、`_`。
pub(crate) fn valid_provider_id(provider_id: &str) -> bool {
    !provider_id.is_empty()
        && provider_id.len() <= 64
        && provider_id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_')
}

fn resolve_icon_ref(icon: &str) -> Option<(Arc<[u8]>, &'static str)> {
    if icon.starts_with("data:image/") {
        let url = url_from_data_uri(icon)?;
        let file = url.strip_prefix("/plugins/pack-icons/")?;
        return lookup_cached(file);
    }
    if let Some(file) = icon.strip_prefix("/plugins/pack-icons/") {
        if !valid_filename(file) {
            return None;
        }
        return lookup_cached(file);
    }
    None
}

fn read_provider_icon_from_packs(
    provider_id: &str,
    packs: &[super::PackSummary],
) -> Option<(Arc<[u8]>, &'static str)> {
    if !valid_provider_id(provider_id) {
        return None;
    }
    let base_id = provider_id
        .strip_suffix("-intl")
        .or_else(|| provider_id.strip_suffix("-cn"))
        .filter(|base| !base.is_empty());
    let mut candidates: Vec<((bool, bool, bool, bool), &str)> = Vec::new();
    for pack in packs {
        let Some(icon) = pack.icon.as_deref().filter(|raw| !raw.is_empty()) else {
            continue;
        };
        let matched = pack
            .providers
            .iter()
            .find(|item| item.id == provider_id)
            .map(|item| (true, item))
            .or_else(|| {
                base_id.and_then(|base| {
                    pack.providers
                        .iter()
                        .find(|item| item.id == base)
                        .map(|item| (false, item))
                })
            });
        let Some((exact, provider)) = matched else {
            continue;
        };
        let active = pack.enabled && provider.enabled && provider.overridden_by.is_none();
        candidates.push(((exact, active, provider.loaded, pack.providers.len() == 1), icon));
    }
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    for (_, icon) in candidates {
        if let Some(found) = resolve_icon_ref(icon) {
            return Some(found);
        }
    }
    None
}

/// 读取已安装插件包自带的提供商图标（优先复用 `list_packs()` 摘要与内容寻址缓存）。
pub(crate) fn read_provider_icon(provider_id: &str) -> Option<(Arc<[u8]>, &'static str)> {
    if !valid_provider_id(provider_id) {
        return None;
    }
    let packs = super::list_packs();
    read_provider_icon_from_packs(provider_id, &packs)
}

/// 读取内容寻址的插件包/商店图标；未命中时做一次节流预热以兼容服务重启后的旧浏览器缓存。
pub(crate) fn read(file: &str) -> Option<(Arc<[u8]>, &'static str)> {
    if !valid_filename(file) {
        return None;
    }
    if let Some(hit) = lookup_cached(file) {
        return Some(hit);
    }
    warm_from_known_sources();
    lookup_cached(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::plugin_host::{
        PackInstallSource, PackProviderSummary, PackSummary, PackSupportState, ProviderCategory,
    };

    fn make_pack(
        id: &str,
        enabled: bool,
        icon: Option<String>,
        providers: Vec<PackProviderSummary>,
    ) -> PackSummary {
        PackSummary {
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            version: "0.1.0".to_string(),
            support_state: PackSupportState::Supported,
            required_version: None,
            update_required: false,
            upgrade_app_required: false,
            compatibility_error: None,
            unavailable_reason: None,
            enabled,
            signed: false,
            installed_at: 0,
            providers,
            host: None,
            startup: None,
            provider_category: ProviderCategory::Agent,
            entry_present: true,
            protocol: 1,
            homepage: None,
            funding: Vec::new(),
            icon,
            source: PackInstallSource::Local,
            wasm_origins: Vec::new(),
            wasm_requires: Vec::new(),
            ui: Vec::new(),
        }
    }

    fn make_provider(id: &str, enabled: bool, loaded: bool) -> PackProviderSummary {
        PackProviderSummary {
            id: id.to_string(),
            label: id.to_string(),
            enabled,
            loaded,
            overridden_by: None,
        }
    }

    fn svg_data_uri(tag: &str) -> (String, Vec<u8>) {
        let raw = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><title>{tag}</title></svg>")
            .into_bytes();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&raw);
        (format!("data:image/svg+xml;base64,{encoded}"), raw)
    }

    #[test]
    fn valid_provider_id_rejects_traversal_and_invalid_chars() {
        assert!(valid_provider_id("workbuddy"));
        assert!(valid_provider_id("minimax-code_2"));
        assert!(!valid_provider_id(""));
        assert!(!valid_provider_id(&"a".repeat(65)));
        assert!(!valid_provider_id("WorkBuddy"));
        assert!(!valid_provider_id("../workbuddy"));
        assert!(!valid_provider_id("foo/bar"));
        assert!(!valid_provider_id("foo\\bar"));
        assert!(!valid_provider_id("foo.bar"));
    }

    #[test]
    fn read_provider_icon_from_packs_supports_data_uri_url_and_region_suffix() {
        let (data_uri, svg_bytes) = svg_data_uri("dynamic-exact");
        let cached_url = url_from_data_uri(&data_uri).unwrap_or_default();
        assert!(cached_url.starts_with("/plugins/pack-icons/"));

        let (base_uri, base_bytes) = svg_data_uri("dynamic-base");
        let (intl_uri, intl_bytes) = svg_data_uri("dynamic-intl");

        let packs = vec![
            make_pack(
                "pack-url",
                true,
                Some(cached_url),
                vec![make_provider("community-url", true, true)],
            ),
            make_pack(
                "pack-base",
                true,
                Some(base_uri),
                vec![make_provider("demo-region", true, true)],
            ),
            make_pack(
                "pack-intl",
                true,
                Some(intl_uri),
                vec![make_provider("demo-exact-intl", true, true)],
            ),
            make_pack(
                "pack-intl-base",
                true,
                Some(svg_data_uri("dynamic-intl-base").0),
                vec![make_provider("demo-exact", true, true)],
            ),
        ];

        // 已注册 /plugins/pack-icons/... 命中
        let url_hit = read_provider_icon_from_packs("community-url", &packs);
        assert_eq!(
            url_hit.as_ref().map(|(bytes, mime)| (bytes.as_ref(), *mime)),
            Some((svg_bytes.as_slice(), "image/svg+xml"))
        );

        // 去掉 -intl / -cn 地区后缀匹配基础 id
        let suffix_hit = read_provider_icon_from_packs("demo-region-intl", &packs);
        assert_eq!(
            suffix_hit
                .as_ref()
                .map(|(bytes, mime)| (bytes.as_ref(), *mime)),
            Some((base_bytes.as_slice(), "image/svg+xml"))
        );
        let cn_hit = read_provider_icon_from_packs("demo-region-cn", &packs);
        assert_eq!(
            cn_hit.as_ref().map(|(bytes, mime)| (bytes.as_ref(), *mime)),
            Some((base_bytes.as_slice(), "image/svg+xml"))
        );

        // 精确匹配优先于基础 id 匹配
        let exact_hit = read_provider_icon_from_packs("demo-exact-intl", &packs);
        assert_eq!(
            exact_hit
                .as_ref()
                .map(|(bytes, mime)| (bytes.as_ref(), *mime)),
            Some((intl_bytes.as_slice(), "image/svg+xml"))
        );

        // 非法 id 与未命中均返回 None
        assert!(read_provider_icon_from_packs("../pack-url", &packs).is_none());
        assert!(read_provider_icon_from_packs("not-installed", &packs).is_none());
    }
}
