//! 指纹参考库加载、按需下载与本地缓存（兼容 `Ikaleio/lm-detector` `lmfpd-data-v1` 格式）。
//!
//! 缓存文件落在 `{config_dir}/fingerprint/lmfpd-data.bin`（遵循 `AGENT2API_PROXY_HOME` 隔离），
//! 不随安装包内嵌 5MB+ 权重文件；首次进入指纹检测或点「检查更新」时从官方源与国内镜像按序拉取。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::server::config;
use crate::server::core::egress;
use crate::server::logging;

use super::codec;
use super::ranker::Ranker;

/// 官方数据源与国内 jsDelivr 镜像（与 `lmfpd` Rust SDK 同源）。
pub const DEFAULT_DATA_URLS: &[&str] = &[
    "https://lm.ikale.io/data/",
    "https://cdn.jsdmirror.com/npm/lmfpd-data@latest/",
];

const DATA_SCHEMA: &str = "lmfpd-data-v1";
const DETECTOR_SCHEMA: &str = "shared-detector-v2";
const BUNDLE_FILE: &str = "bundle.json";
const DETECTOR_FILE: &str = "shared_detector.bin";
const CACHE_SUBDIR: &str = "fingerprint";
const CACHE_FILENAME: &str = "lmfpd-data.bin";
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(12);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(40);
/// 解压后体积上界（防止畸形 zstd 压缩流耗尽内存；当前库约 5.4 MB）。
const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
/// 自动后台检查间隔（24 小时）。
const AUTO_CHECK_TTL_SECS: u64 = 24 * 3600;

#[derive(Clone, Debug, Serialize)]
pub struct BankModelInfo {
    pub id: String,
    pub display_name: String,
    pub family: String,
    pub family_name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CalibrationInfo {
    pub method: String,
    pub run: String,
    pub tau: f64,
    pub sha256: Option<String>,
}

pub(crate) struct ReferenceData {
    pub built_at: String,
    pub base_sha256: String,
    pub detector_sha256: String,
    pub models: Vec<BankModelInfo>,
    pub ranker: Ranker,
    pub calibration: Option<(CalibrationInfo, f64)>,
}

struct LoadedBank {
    data: Arc<ReferenceData>,
    cache_path: PathBuf,
    source: String,
    checked_at_ms: i64,
}

static BANK_STATE: LazyLock<RwLock<Option<LoadedBank>>> = LazyLock::new(|| RwLock::new(None));
static LAST_ERROR: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));
static REFRESH_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

#[derive(Deserialize)]
struct RawBundle {
    #[serde(default)]
    built_at: Option<String>,
    #[serde(default)]
    models: Vec<RawBankModel>,
}

#[derive(Deserialize)]
struct RawBankModel {
    id: String,
    display_name: String,
    family: String,
    family_name: String,
    response_count: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BankStatus {
    pub ready: bool,
    pub built_at: Option<String>,
    pub model_count: usize,
    pub models: Vec<BankModelInfo>,
    pub sha256: Option<String>,
    pub source: Option<String>,
    pub checked_at_ms: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RefreshResult {
    pub updated: bool,
    pub message: String,
    pub status: BankStatus,
}

fn cache_path() -> PathBuf {
    config::config_dir().join(CACHE_SUBDIR).join(CACHE_FILENAME)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn system_time_to_ms(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn set_last_error(message: Option<String>) {
    if let Ok(mut guard) = LAST_ERROR.write() {
        *guard = message;
    }
}

fn get_last_error() -> Option<String> {
    LAST_ERROR.read().ok().and_then(|g| g.clone())
}

fn json_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn json_strings(value: Option<&Value>) -> Option<Vec<&str>> {
    value?.as_array()?.iter().map(Value::as_str).collect()
}

fn parse_calibration(detector: &Value, model_ids: &[&str]) -> Option<(CalibrationInfo, f64)> {
    let head = detector.get("calibration")?;
    let binding = head.get("binding")?;
    let tau = head.get("tau")?.as_f64()?;
    let valid = json_str(head, "schema") == Some("shared-confidence-v2")
        && json_str(head, "method") == Some("ranking-temperature")
        && tau.is_finite()
        && (0.001..=1000.0).contains(&tau)
        && json_str(binding, "base_sha256")
            .is_some_and(|s| Some(s) == json_str(detector, "base_sha256"))
        && json_str(binding, "reference_sha256")
            .is_some_and(|s| Some(s) == json_str(detector, "source_reference_sha256"))
        && json_strings(binding.get("model_ids")).is_some_and(|ids| ids == model_ids);
    valid.then(|| {
        let info = CalibrationInfo {
            method: "ranking-temperature".to_string(),
            run: json_str(head, "calibration_run").unwrap_or_default().to_string(),
            tau,
            sha256: json_str(detector, "calibration_sha256").map(ToString::to_string),
        };
        (info, tau)
    })
}

pub(crate) fn decode_data(
    bundle_bytes: &[u8],
    detector_bytes: &[u8],
    detector_sha256: String,
) -> Result<ReferenceData, String> {
    let bank: RawBundle =
        serde_json::from_slice(bundle_bytes).map_err(|e| format!("指纹库元数据解析失败：{e}"))?;
    let decoded = codec::decode(detector_bytes)
        .ok_or_else(|| "指纹权重文件格式损坏或版本不兼容".to_string())?;
    let header = &decoded.header;
    let model_ids = json_strings(header.get("model_ids")).unwrap_or_default();
    let response_counts = header
        .get("response_counts")
        .and_then(|v| decoded.vec(v))
        .unwrap_or_default();
    let matches = json_str(header, "schema") == Some(DETECTOR_SCHEMA)
        && bank.built_at.is_some()
        && bank.built_at.as_deref() == json_str(header, "bank_built_at")
        && bank.models.len() == model_ids.len()
        && response_counts.len() == model_ids.len()
        && bank
            .models
            .iter()
            .zip(&model_ids)
            .zip(&response_counts)
            .all(|((m, id), count)| m.id == *id && m.response_count == *count);
    if !matches {
        return Err("指纹参考库与权重头部不匹配".to_string());
    }
    let ranker = decoded
        .ranker(model_ids.len())
        .ok_or_else(|| "指纹排序器矩阵维度校验失败".to_string())?;
    let calibration = parse_calibration(header, &model_ids);
    let base_sha256 = json_str(header, "base_sha256")
        .ok_or_else(|| "指纹权重缺少 base_sha256".to_string())?
        .to_string();
    Ok(ReferenceData {
        built_at: bank.built_at.unwrap_or_default(),
        base_sha256,
        detector_sha256,
        models: bank
            .models
            .into_iter()
            .map(|m| BankModelInfo {
                id: m.id,
                display_name: m.display_name,
                family: m.family,
                family_name: m.family_name,
            })
            .collect(),
        ranker,
        calibration,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn read_disk_cache(path: &Path) -> Option<LoadedBank> {
    let bytes = fs::read(path).ok()?;
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let length = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let bundle_end = 4usize.checked_add(length)?;
    let bundle = bytes.get(4..bundle_end)?;
    let detector = bytes.get(bundle_end..)?;
    let bundle_json: Value = serde_json::from_slice(bundle).ok()?;
    let version = bundle_json
        .get("files")?
        .get(DETECTOR_FILE)?
        .get("sha256")?
        .as_str()?
        .to_string();
    let data = decode_data(bundle, detector, version).ok()?;
    Some(LoadedBank {
        data: Arc::new(data),
        cache_path: path.to_path_buf(),
        source: "本地缓存".to_string(),
        checked_at_ms: system_time_to_ms(modified),
    })
}

fn write_disk_cache(path: &Path, bundle: &[u8], detector: &[u8]) {
    let mut suffix = [0u8; 6];
    let _ = getrandom::getrandom(&mut suffix);
    let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let mut staging = path.as_os_str().to_owned();
    staging.push(format!(".tmp-{hex}"));
    let staging = PathBuf::from(staging);
    let mut packed = Vec::with_capacity(4 + bundle.len() + detector.len());
    packed.extend_from_slice(&(bundle.len() as u32).to_le_bytes());
    packed.extend_from_slice(bundle);
    packed.extend_from_slice(detector);
    let ok = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&staging, &packed))
        .and_then(|()| fs::rename(&staging, path));
    if ok.is_err() {
        let _ = fs::remove_file(&staging);
    }
}

fn touch_disk_cache(path: &Path) {
    if let Ok(file) = fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn decompress_zstd(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let decoder = zstd::stream::Decoder::new(compressed)
        .map_err(|e| format!("解压 zstd 流失败：{e}"))?;
    let mut limited = decoder.take((MAX_DECOMPRESSED_BYTES + 1) as u64);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("读取解压内容失败：{e}"))?;
    if out.len() > MAX_DECOMPRESSED_BYTES {
        return Err("解压后的指纹库超过安全大小上限".to_string());
    }
    Ok(out)
}

async fn download_bytes(
    client: &reqwest::Client,
    url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| egress::describe_error_detail(&e))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| egress::describe_error_detail(&e))?;
    Ok(bytes.to_vec())
}

enum SourceOutcome {
    Unchanged { source: String },
    Updated(LoadedBank),
}

async fn fetch_from_source(
    client: &reqwest::Client,
    source: &str,
    path: &Path,
    cached_sha256: Option<&str>,
) -> Result<SourceOutcome, String> {
    let bundle_url = format!("{source}{BUNDLE_FILE}");
    let bundle_bytes = download_bytes(client, &bundle_url, BUNDLE_TIMEOUT).await?;
    let bundle: Value = serde_json::from_slice(&bundle_bytes)
        .map_err(|e| format!("bundle.json 解析失败：{e}"))?;
    let schema = bundle.get("schema").and_then(Value::as_str).unwrap_or("");
    let detector_schema = bundle
        .get("detector_schema")
        .and_then(Value::as_str)
        .unwrap_or("");
    if schema != DATA_SCHEMA || detector_schema != DETECTOR_SCHEMA {
        return Err(format!(
            "指纹库协议版本不兼容（{schema}/{detector_schema}），请更新软件"
        ));
    }
    let file = bundle
        .get("files")
        .and_then(|f| f.get(DETECTOR_FILE))
        .ok_or_else(|| "bundle.json 缺少 shared_detector.bin 定义".to_string())?;
    let expected_sha = file
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(current) = cached_sha256 {
        if !expected_sha.is_empty() && current == expected_sha {
            touch_disk_cache(path);
            return Ok(SourceOutcome::Unchanged {
                source: source.to_string(),
            });
        }
    }
    let parts = file
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| "bundle.json 缺少分片列表".to_string())?;
    let mut compressed = Vec::new();
    for part in parts {
        let name = part
            .as_str()
            .ok_or_else(|| "bundle.json 分片名无效".to_string())?;
        // 仅允许简单文件名，防止路径穿越
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err("bundle.json 分片路径非法".to_string());
        }
        let chunk = download_bytes(client, &format!("{source}chunks/{name}"), CHUNK_TIMEOUT).await?;
        compressed.extend_from_slice(&chunk);
    }

    let path_buf = path.to_path_buf();
    let expected_sha_clone = expected_sha.clone();
    let bundle_clone = bundle_bytes.clone();
    let decoded = tokio::task::spawn_blocking(move || -> Result<ReferenceData, String> {
        let detector_bytes = decompress_zstd(&compressed)?;
        if !expected_sha_clone.is_empty() {
            let actual = sha256_hex(&detector_bytes);
            if !actual.eq_ignore_ascii_case(&expected_sha_clone) {
                return Err("指纹库 SHA-256 校验失败，已拒绝加载".to_string());
            }
        }
        let data = decode_data(&bundle_clone, &detector_bytes, expected_sha_clone)?;
        write_disk_cache(&path_buf, &bundle_clone, &detector_bytes);
        Ok(data)
    })
    .await
    .map_err(|e| format!("指纹库解码任务异常：{e}"))??;

    Ok(SourceOutcome::Updated(LoadedBank {
        data: Arc::new(decoded),
        cache_path: path.to_path_buf(),
        source: source.to_string(),
        checked_at_ms: now_ms(),
    }))
}

/// 若内存尚未加载（或配置目录已切换），尝试从磁盘缓存恢复。
fn try_hydrate_from_disk() {
    let path = cache_path();
    let needs_load = BANK_STATE
        .read()
        .map(|g| g.as_ref().map(|b| b.cache_path != path).unwrap_or(true))
        .unwrap_or(true);
    if !needs_load {
        return;
    }
    if let Some(loaded) = read_disk_cache(&path) {
        if let Ok(mut guard) = BANK_STATE.write() {
            *guard = Some(loaded);
        }
        set_last_error(None);
    }
}

pub fn status() -> BankStatus {
    try_hydrate_from_disk();
    if let Ok(guard) = BANK_STATE.read() {
        if let Some(bank) = guard.as_ref() {
            return BankStatus {
                ready: true,
                built_at: Some(bank.data.built_at.clone()),
                model_count: bank.data.models.len(),
                models: bank.data.models.clone(),
                sha256: Some(bank.data.detector_sha256.clone()),
                source: Some(bank.source.clone()),
                checked_at_ms: Some(bank.checked_at_ms),
                error: get_last_error(),
            };
        }
    }
    BankStatus {
        ready: false,
        built_at: None,
        model_count: 0,
        models: Vec::new(),
        sha256: None,
        source: None,
        checked_at_ms: None,
        error: get_last_error(),
    }
}

/// 取得当前可用的参考库；如果磁盘与内存都没有，按需在线拉取一次；若缓存过期则在后台静默刷新。
pub(crate) async fn ensure_loaded() -> Result<Arc<ReferenceData>, String> {
    try_hydrate_from_disk();
    let existing = BANK_STATE.read().ok().and_then(|g| {
        g.as_ref()
            .map(|b| (b.data.clone(), b.checked_at_ms))
    });
    if let Some((data, checked_at_ms)) = existing {
        let age_secs = ((now_ms() - checked_at_ms).max(0) / 1000) as u64;
        if age_secs >= AUTO_CHECK_TTL_SECS {
            tokio::spawn(async {
                let _ = refresh().await;
            });
        }
        return Ok(data);
    }
    let result = refresh().await;
    if result.status.ready {
        if let Ok(guard) = BANK_STATE.read() {
            if let Some(bank) = guard.as_ref() {
                return Ok(bank.data.clone());
            }
        }
    }
    Err(result
        .status
        .error
        .unwrap_or_else(|| "无法加载本地指纹参考库".to_string()))
}

/// 主动检查并下载/更新指纹参考库（官方源优先，失败自动切国内镜像）。
pub async fn refresh() -> RefreshResult {
    let _lock = REFRESH_LOCK.lock().await;
    try_hydrate_from_disk();

    let path = cache_path();
    let cached_sha = BANK_STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|b| b.data.detector_sha256.clone()));

    let client = egress::client_for_system_proxy();
    let mut errors = Vec::new();
    for &source in DEFAULT_DATA_URLS {
        match fetch_from_source(&client, source, &path, cached_sha.as_deref()).await {
            Ok(SourceOutcome::Unchanged { source }) => {
                if let Ok(mut guard) = BANK_STATE.write() {
                    if let Some(bank) = guard.as_mut() {
                        bank.checked_at_ms = now_ms();
                    }
                }
                set_last_error(None);
                logging::log("[Fingerprint]", &format!("指纹参考库已是最新（{source}）"));
                return RefreshResult {
                    updated: false,
                    message: "本地指纹库已是最新版本".to_string(),
                    status: status(),
                };
            }
            Ok(SourceOutcome::Updated(loaded)) => {
                let count = loaded.data.models.len();
                let built = loaded.data.built_at.clone();
                if let Ok(mut guard) = BANK_STATE.write() {
                    *guard = Some(loaded);
                }
                set_last_error(None);
                logging::log(
                    "[Fingerprint]",
                    &format!("已更新指纹参考库：{count} 个基准模型（{built}，来源 {source}）"),
                );
                return RefreshResult {
                    updated: true,
                    message: format!("指纹库已就绪（共 {count} 个基准模型）"),
                    status: status(),
                };
            }
            Err(err) => {
                errors.push(format!("{source}: {err}"));
            }
        }
    }

    let detail = format!("拉取指纹参考库失败：{}", errors.join("；"));
    logging::log("[Fingerprint]", &detail);
    set_last_error(Some(detail.clone()));
    RefreshResult {
        updated: false,
        message: detail,
        status: status(),
    }
}
