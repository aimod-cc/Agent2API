//! 官方模型基准单价检索（对接 `models.dev` 全量提供商目录 + 本地内嵌快照 `modelsdev.json`）。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::core::model_meta::snapshot;
use crate::server::core::update::website as official;
use crate::server::db::Db;
use crate::server::logging;

use super::peak::peak_kind_for;
use super::types::ModelPrice;

pub const PROVIDER_PRICES_KV_KEY: &str = "modelsDevProviderPrices";
const CATALOG_TTL_MS: i64 = 12 * 3600 * 1000;
const CATALOG_RETRY_MS: i64 = 10 * 60 * 1000;
const CATALOG_LIMIT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CachedCatalogEntry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    canonical: String,
    cost: ModelPrice,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CachedProviderPrices {
    #[serde(rename = "updatedAt", default)]
    updated_at: i64,
    #[serde(default)]
    providers: BTreeMap<String, BTreeMap<String, CachedCatalogEntry>>,
}

#[derive(Default)]
struct BuiltCatalogIndex {
    updated_at: i64,
    by_provider: HashMap<String, HashMap<String, ModelPrice>>,
    makers: HashMap<String, ModelPrice>,
}

#[derive(Default)]
struct RefreshGuard {
    db_loaded: bool,
    refreshing: bool,
    failed_at: i64,
}

static DB: OnceLock<Option<Db>> = OnceLock::new();
static INDEX: OnceLock<RwLock<Arc<BuiltCatalogIndex>>> = OnceLock::new();
static REFRESH: OnceLock<Mutex<RefreshGuard>> = OnceLock::new();

pub fn install(db: Option<Db>) {
    let loaded = db.as_ref().and_then(read_db_catalog_from);
    let _ = DB.set(db);
    {
        let mut guard = refresh_lock().lock().unwrap_or_else(|e| e.into_inner());
        guard.db_loaded = true;
    }
    if let Some(cached) = loaded {
        let built = Arc::new(build_index(&cached));
        if let Ok(mut w) = index_lock().write() {
            *w = built;
        }
    }
}

fn index_lock() -> &'static RwLock<Arc<BuiltCatalogIndex>> {
    INDEX.get_or_init(|| RwLock::new(Arc::new(BuiltCatalogIndex::default())))
}

fn refresh_lock() -> &'static Mutex<RefreshGuard> {
    REFRESH.get_or_init(|| Mutex::new(RefreshGuard::default()))
}

/// 返回内存中的价格目录索引；若过期则在后台触发异步刷新。
///
/// 不在读取路径上访问 `Db`（持久化缓存已在 `install` 时装入），避免在数据库事务闭包内调用计价时重入 `Db` 互斥锁导致死锁。
fn ensure_loaded() -> Arc<BuiltCatalogIndex> {
    let now = logging::now_ms();
    let trigger = {
        let mut guard = refresh_lock().lock().unwrap_or_else(|e| e.into_inner());
        guard.db_loaded = true;
        let updated_at = index_lock()
            .read()
            .map(|r| r.updated_at)
            .unwrap_or(0);
        let stale = updated_at <= 0 || now.saturating_sub(updated_at) >= CATALOG_TTL_MS;
        let cooling = guard.failed_at > 0 && now.saturating_sub(guard.failed_at) < CATALOG_RETRY_MS;
        if stale
            && tokio::runtime::Handle::try_current().is_ok()
            && !guard.refreshing
            && !cooling
            && crate::server::config::models_dev_enabled()
        {
            guard.refreshing = true;
            true
        } else {
            false
        }
    };
    if trigger {
        crate::spawn_task(async move {
            refresh_live().await;
        });
    }
    index_lock()
        .read()
        .map(|r| Arc::clone(&r))
        .unwrap_or_else(|e| Arc::clone(&e.into_inner()))
}

fn read_db_catalog_from(db: &Db) -> Option<CachedProviderPrices> {
    let raw: Option<String> = db.with(|conn: &Connection| {
        conn.query_row(
            "SELECT value FROM kv WHERE key = ?1",
            params![PROVIDER_PRICES_KV_KEY],
            |row| row.get(0),
        )
        .ok()
    })?;
    serde_json::from_str(&raw?).ok()
}

fn write_db_catalog(cached: &CachedProviderPrices) {
    let Some(Some(db)) = DB.get() else { return };
    let Ok(text) = serde_json::to_string(cached) else { return };
    let _ = db.with(|conn: &Connection| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![PROVIDER_PRICES_KV_KEY, text],
        )
        .is_ok()
    });
}

async fn refresh_live() {
    let result = fetch_compact_provider_catalog().await;
    let now = logging::now_ms();
    let mut guard = refresh_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.refreshing = false;
    match result {
        Ok(mut cached) => {
            cached.updated_at = now;
            guard.failed_at = 0;
            drop(guard);
            let built = Arc::new(build_index(&cached));
            if let Ok(mut w) = index_lock().write() {
                *w = built;
            }
            write_db_catalog(&cached);
            super::bump_generation();
        }
        Err(err) => {
            guard.failed_at = now;
            logging::verbose("[Pricing]", &format!("拉取 models.dev 完整价格目录失败，沿用内嵌与本地缓存: {err}"));
        }
    }
}

async fn fetch_compact_provider_catalog() -> Result<CachedProviderPrices, String> {
    let headers = [
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), "Agent2API-pricing".to_string()),
    ];
    let mut last_err = String::new();
    for url in [official::CDN_MODELS_CATALOG_URL, official::API_MODELS_CATALOG_URL] {
        match official::request(url, &headers, Some(30_000)).await {
            Ok(resp) if resp.status().is_success() => {
                if resp.content_length().is_some_and(|len| len > CATALOG_LIMIT_BYTES as u64) {
                    last_err = "目录体积超出上限".to_string();
                    continue;
                }
                let bytes = match resp.bytes().await {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        last_err = format!("读取响应失败: {err}");
                        continue;
                    }
                };
                if bytes.len() > CATALOG_LIMIT_BYTES {
                    last_err = "目录体积超出上限".to_string();
                    continue;
                }
                let root: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        last_err = format!("解析 JSON 失败: {err}");
                        continue;
                    }
                };
                if let Some(parsed) = extract_compact_catalog(&root) {
                    return Ok(parsed);
                }
                last_err = "目录格式缺少有效价格".to_string();
            }
            Ok(resp) => {
                last_err = format!("HTTP {}", resp.status());
            }
            Err(err) => {
                last_err = err.message;
            }
        }
    }
    Err(last_err)
}

fn extract_compact_catalog(root: &Value) -> Option<CachedProviderPrices> {
    let providers_obj = root.as_object()?;
    let mut providers = BTreeMap::new();
    for (pid, provider_val) in providers_obj {
        let Some(models_obj) = provider_val.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut pmap = BTreeMap::new();
        for (mid, entry_val) in models_obj {
            let Some(cost_val) = entry_val.get("cost") else { continue };
            let canonical = entry_val
                .get("canonical_model_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let id_hint = if canonical.is_empty() { mid.as_str() } else { canonical.as_str() };
            let Some(cost) = ModelPrice::parse_json(cost_val, Some(id_hint)) else {
                continue;
            };
            pmap.insert(mid.clone(), CachedCatalogEntry { canonical, cost });
        }
        if !pmap.is_empty() {
            providers.insert(pid.clone(), pmap);
        }
    }
    (!providers.is_empty()).then_some(CachedProviderPrices {
        updated_at: logging::now_ms(),
        providers,
    })
}

fn build_index(cached: &CachedProviderPrices) -> BuiltCatalogIndex {
    let mut by_provider: HashMap<String, HashMap<String, ModelPrice>> = HashMap::new();
    let mut lab_makers: HashMap<String, (ModelPrice, u8, String)> = HashMap::new();
    for (pid, models) in &cached.providers {
        let pid_lower = pid.to_ascii_lowercase();
        // 包月 / Coding Plan / Token Plan 渠道列出的是会员套餐口径（常见全 0），
        // 不能当作按量付费的模型单价或官方基准价。
        if is_coding_plan_provider(&pid_lower) {
            continue;
        }
        let p_entry = by_provider.entry(pid_lower.clone()).or_default();
        for (mid, entry) in models {
            let is_zero = entry.cost.is_zero();
            if !is_zero || is_explicit_free_catalog_entry(mid) {
                let bare_mid = bare_id(mid);
                p_entry.entry(mid.to_ascii_lowercase()).or_insert_with(|| entry.cost.clone());
                p_entry.entry(bare_mid.clone()).or_insert_with(|| entry.cost.clone());
                p_entry.entry(bare_mid.replace('.', "-")).or_insert_with(|| entry.cost.clone());
                p_entry.entry(same_model_key(mid)).or_insert_with(|| entry.cost.clone());
            }

            // models.dev 中全 0 价格（单家免费档、未公布定价的预览模型、开源权重条目等）
            // 不可进入跨提供商的官方基准价索引，否则会把「查不到定价」误判成「官方免费」。
            if is_zero {
                continue;
            }
            let canon = if entry.canonical.is_empty() {
                mid.as_str()
            } else {
                entry.canonical.as_str()
            };
            let prio = maker_priority(canon, pid);
            for key in candidate_keys(canon).into_iter().chain(candidate_keys(mid)) {
                let replace = match lab_makers.get(&key) {
                    None => true,
                    Some((_, prev_prio, prev_pid)) => {
                        prio > *prev_prio || (prio == *prev_prio && pid_lower < *prev_pid)
                    }
                };
                if replace {
                    lab_makers.insert(key, (entry.cost.clone(), prio, pid_lower.clone()));
                }
            }
        }
    }
    BuiltCatalogIndex {
        updated_at: cached.updated_at,
        by_provider,
        makers: lab_makers.into_iter().map(|(k, (p, _, _))| (k, p)).collect(),
    }
}

fn is_coding_plan_provider(pid: &str) -> bool {
    pid.trim().to_ascii_lowercase().contains("-plan")
}

fn is_explicit_free_catalog_entry(mid: &str) -> bool {
    let lower = mid.trim().to_ascii_lowercase();
    lower.ends_with(":free") || lower.ends_with("-free")
}

fn is_cn_catalog_variant(pid: &str) -> bool {
    matches!(
        pid.trim().to_ascii_lowercase().as_str(),
        "zhipuai"
            | "moonshotai-cn"
            | "minimax-cn"
            | "alibaba-cn"
            | "stepfun-cn"
            | "tencent-tokenhub-cn"
            | "siliconflow-cn"
    )
}

fn maker_priority(canon: &str, pid: &str) -> u8 {
    let pid_lower = pid.trim().to_ascii_lowercase();
    let Some((lab, _)) = canon.split_once('/') else {
        return if is_cn_catalog_variant(&pid_lower) { 2 } else { 0 };
    };
    let lab_lower = lab.trim().to_ascii_lowercase();
    let is_intl_alias = matches!(
        (lab_lower.as_str(), pid_lower.as_str()),
        ("zhipuai", "zai")
            | ("bytedance-seed", "volcengine")
            | ("huawei", "huawei-maas")
            | ("tencent", "tencent-tokenhub")
    );
    if is_intl_alias || (lab_lower == pid_lower && !is_cn_catalog_variant(&pid_lower)) {
        return 3;
    }
    if is_cn_catalog_variant(&pid_lower)
        && (lab_lower == pid_lower || pid_lower.starts_with(&format!("{lab_lower}-")))
    {
        return 2;
    }
    0
}

/// 剥离厂商前缀、括号修饰、冒号后缀，提取裸 ID（小写）。
pub fn bare_id(id: &str) -> String {
    let trimmed = id.trim();
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed);
    tail.to_ascii_lowercase()
}

fn cut_suffix_char(s: &str, ch: char) -> &str {
    s.split_once(ch).map(|(head, _)| head.trim()).unwrap_or(s)
}

fn strip_brackets(s: &str) -> String {
    let Some(idx) = s.find('[') else {
        return s.to_string();
    };
    if s[idx..].contains(']') {
        s[..idx].trim().to_string()
    } else {
        s.to_string()
    }
}

fn is_snapshot_date(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if s.len() == 8 && s.starts_with("20") {
        return true;
    }
    if s.len() == 6 {
        let Ok(yy) = s[0..2].parse::<u32>() else { return false };
        let Ok(mm) = s[2..4].parse::<u32>() else { return false };
        let Ok(dd) = s[4..6].parse::<u32>() else { return false };
        return (23..=39).contains(&yy) && (1..=12).contains(&mm) && (1..=31).contains(&dd);
    }
    false
}

/// 生成跨厂商一致的模型名键（对齐 magpie `SameModel`：小数点/下划线/空白归一化为 `-`、去掉日期快照后缀）。
pub fn same_model_key(id: &str) -> String {
    let mut k = bare_id(id);
    // 连续空白 / 下划线 / 连字符压成单连字符
    let mut collapsed = String::with_capacity(k.len());
    let mut last_dash = false;
    for ch in k.chars() {
        if ch == '-' || ch == '_' || ch.is_whitespace() {
            if !collapsed.is_empty() && !last_dash {
                collapsed.push('-');
                last_dash = true;
            }
        } else {
            collapsed.push(ch);
            last_dash = false;
        }
    }
    k = collapsed.trim_matches('-').to_string();
    // 版本号中间的点或 `p` 转为 `-`（如 `4.6` → `4-6`，`v4p1` → `v4-1`）
    let bytes = k.as_bytes().to_vec();
    if bytes.len() >= 3 {
        let mut out = bytes.clone();
        for i in 1..(bytes.len() - 1) {
            if (bytes[i] == b'.' || bytes[i] == b'p')
                && bytes[i - 1].is_ascii_digit()
                && bytes[i + 1].is_ascii_digit()
            {
                out[i] = b'-';
            }
        }
        if let Ok(converted) = String::from_utf8(out) {
            k = converted;
        }
    }
    if let Some(pos) = k.rfind(['-', '@']) {
        if is_snapshot_date(&k[pos + 1..]) {
            k.truncate(pos);
        }
    }
    k
}

pub fn candidate_keys(model: &str) -> Vec<String> {
    let raw = model.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut push = |item: String| {
        if !item.is_empty() && !candidates.contains(&item) {
            candidates.push(item);
        }
    };
    push(raw.clone());
    let bare = bare_id(&raw);
    push(bare.clone());
    let unbracketed = strip_brackets(&bare);
    push(unbracketed.clone());
    let no_paren = cut_suffix_char(&unbracketed, '(').to_string();
    push(no_paren.clone());
    let no_colon = cut_suffix_char(&unbracketed, ':').to_string();
    push(no_colon.clone());
    let clean = cut_suffix_char(&no_paren, ':').to_string();
    push(clean.clone());
    for base in [bare, unbracketed, no_colon, clean] {
        push(base.replace('.', "-"));
        push(same_model_key(&base));
        push(snapshot::key_of(&base));
    }
    candidates
}

fn custom_provider_catalog_aliases(provider_id: &str) -> Vec<&'static str> {
    let trimmed = provider_id.trim();
    if !trimmed.starts_with(crate::server::core::custom_providers::ID_PREFIX) {
        return vec![];
    }
    let Some((preset, base_url)) = crate::server::core::custom_providers::pricing_meta(trimmed) else {
        return vec![];
    };
    custom_provider_catalog_aliases_from_meta(&preset, &base_url)
}

fn custom_provider_catalog_aliases_from_meta(preset: &str, base_url: &str) -> Vec<&'static str> {
    match preset {
        "openai" => return vec!["openai"],
        "anthropic" => return vec!["anthropic"],
        "google-ai-studio" => return vec!["google"],
        "vertex-ai" => return vec!["google-vertex", "google"],
        "openrouter" => return vec!["openrouter"],
        "deepseek" => return vec!["deepseek"],
        "glm" => return vec!["zai"],
        "glm-cn" => return vec!["zhipuai"],
        "minimax" => return vec!["minimax"],
        "minimax-cn" => return vec!["minimax-cn"],
        "moonshot" => return vec!["moonshotai"],
        "moonshot-cn" => return vec!["moonshotai-cn"],
        "kimi-code" => return vec!["moonshotai-cn", "moonshotai"],
        "alicode" | "alitp-cn" | "dashscope-cn" => return vec!["alibaba-cn"],
        "alicode-intl" | "alims-intl" | "alitp-intl" => return vec!["alibaba"],
        "volcengine-ark" | "volcengine-ark-payg" => return vec!["volcengine"],
        "xai" => return vec!["xai"],
        "mistral" => return vec!["mistral"],
        "groq" => return vec!["groq"],
        "nvidia" => return vec!["nvidia"],
        "huggingface" => return vec!["huggingface"],
        "siliconflow-cn" => return vec!["siliconflow-cn", "siliconflow"],
        "siliconflow" => {
            return if base_url.contains(".siliconflow.cn") {
                vec!["siliconflow-cn", "siliconflow"]
            } else {
                vec!["siliconflow"]
            };
        }
        "stepfun" | "step-plan" => return vec!["stepfun"],
        "stepfun-cn" | "step-plan-cn" => return vec!["stepfun-cn"],
        "tencent-tokenhub" => return vec!["tencent-tokenhub"],
        "tencent-tokenhub-cn" | "tencent-tokenplan-cn" => return vec!["tencent-tokenhub-cn"],
        "cloudflare-ai" => return vec!["cloudflare-workers-ai"],
        "cloudflare-gateway" => return vec!["cloudflare-ai-gateway"],
        "vercel-ai" => return vec!["vercel"],
        "302ai" => return vec!["302ai"],
        "zenmux" => return vec!["zenmux"],
        "aihubmix" => return vec!["aihubmix"],
        "xiaomi" | "xiaomi-tokenplan" => return vec!["xiaomi"],
        "opencode-go" => return vec!["opencode-go"],
        "opencode-zen" => return vec!["opencode"],
        _ => {}
    }
    if base_url.is_empty() {
        return vec![];
    }
    if base_url.contains("api.openai.com") {
        vec!["openai"]
    } else if base_url.contains("api.anthropic.com") {
        vec!["anthropic"]
    } else if base_url.contains("openrouter.ai") {
        vec!["openrouter"]
    } else if base_url.contains("api.deepseek.com") {
        vec!["deepseek"]
    } else if base_url.contains("api.z.ai") {
        vec!["zai"]
    } else if base_url.contains(".bigmodel.cn") {
        vec!["zhipuai"]
    } else if base_url.contains("api.minimax.io") {
        vec!["minimax"]
    } else if base_url.contains(".minimaxi.com") {
        vec!["minimax-cn"]
    } else if base_url.contains("api.moonshot.ai") {
        vec!["moonshotai"]
    } else if base_url.contains(".moonshot.cn") {
        vec!["moonshotai-cn"]
    } else if base_url.contains("api.kimi.com") {
        vec!["moonshotai-cn", "moonshotai"]
    } else if base_url.contains("aiplatform.googleapis.com") {
        vec!["google-vertex", "google"]
    } else if base_url.contains("token-plan.cn-")
        || base_url.contains("coding.dashscope.aliyuncs.com")
        || (base_url.contains("dashscope.aliyuncs.com") && !base_url.contains("dashscope-intl"))
    {
        vec!["alibaba-cn"]
    } else if base_url.contains("tokenhub.tencentmaas.com") {
        vec!["tencent-tokenhub-cn"]
    } else if base_url.contains("ai-gateway.vercel.sh") {
        vec!["vercel"]
    } else if base_url.contains("api.302.ai") {
        vec!["302ai"]
    } else if base_url.contains("zenmux.ai") {
        vec!["zenmux"]
    } else if base_url.contains("api.x.ai") {
        vec!["xai"]
    } else if base_url.contains("api.mistral.ai") {
        vec!["mistral"]
    } else if base_url.contains("api.groq.com") {
        vec!["groq"]
    } else if base_url.contains("integrate.api.nvidia.com") {
        vec!["nvidia"]
    } else if base_url.contains("router.huggingface.co") {
        vec!["huggingface"]
    } else if base_url.contains(".siliconflow.cn") {
        vec!["siliconflow-cn", "siliconflow"]
    } else if base_url.contains(".siliconflow.com") {
        vec!["siliconflow"]
    } else if base_url.contains("aihubmix.com") {
        vec!["aihubmix"]
    } else if crate::server::core::custom_providers::is_opencode_go_endpoint(&base_url) {
        vec!["opencode-go"]
    } else {
        vec![]
    }
}

fn provider_catalog_aliases(provider_id: &str) -> Vec<&'static str> {
    let builtin = match provider_id.trim().to_ascii_lowercase().as_str() {
        "claude-subscription" => vec!["anthropic"],
        "chatgpt-subscription" | "codex-subscription" => vec!["openai"],
        "copilot-subscription" => vec!["github-copilot", "github-models"],
        "gemini-subscription" | "antigravity" => vec!["google", "google-vertex"],
        "deepseek" => vec!["deepseek"],
        "ollama" | "ollama-cloud" => vec!["ollama-cloud"],
        "openrouter" => vec!["openrouter"],
        "qoder" | "qoder-intl" | "workbuddy" | "workbuddy-intl" | "codebuddy" | "codebuddy-intl"
        | "trae" | "kiro" | "catpaw" | "autoclaw" | "monkeycode" | "tabbit" | "zcode" | "zcode-intl"
        | "codearts" | "raccoon" | "accio" | "accio-cn" | "loomy" | "doubaowork" | "cline-free"
        | "cline-pass" | "iflow" => vec![],
        _ => vec![],
    };
    if !builtin.is_empty() {
        return builtin;
    }
    custom_provider_catalog_aliases(provider_id)
}

/// 按提供商专属清单查官网列表价（优先 `models.dev` 对应提供商，其次品牌制作方 + 内嵌快照）。
pub fn provider_list_price(provider_id: &str, model_id: &str) -> Option<ModelPrice> {
    if super::cn_prices::is_domestic_cn_provider(provider_id) {
        if let Some(price) = super::cn_prices::lookup(model_id, Some(provider_id)) {
            return Some(price);
        }
    }
    let idx = ensure_loaded();
    let pid_lower = provider_id.trim().to_ascii_lowercase();
    let mut keys_to_try: Vec<&str> = Vec::new();
    if !pid_lower.is_empty() {
        keys_to_try.push(pid_lower.as_str());
    }
    for alias in provider_catalog_aliases(provider_id) {
        if !keys_to_try.contains(&alias) {
            keys_to_try.push(alias);
        }
    }
    let candidates = candidate_keys(model_id);
    for pid in keys_to_try {
        let Some(pmap) = idx.by_provider.get(pid) else { continue };
        for cand in &candidates {
            if let Some(price) = pmap.get(cand) {
                let mut resolved = price.clone();
                resolved.apply_one_hour_for(model_id);
                let peak = peak_kind_for(provider_id);
                if !peak.is_empty() {
                    resolved.peak = peak.to_string();
                }
                return Some(resolved);
            }
        }
    }
    None
}

/// 按模型与渠道归属（国内人民币渠道优先使用国内官网人民币价目表）查官方标准价。
pub fn maker_list_price_for_provider(
    provider_id: Option<&str>,
    model_id: &str,
    peak_provider_hint: Option<&str>,
) -> Option<ModelPrice> {
    if provider_id.is_some_and(super::cn_prices::is_domestic_cn_provider) {
        if let Some(price) = super::cn_prices::lookup(model_id, peak_provider_hint) {
            return Some(price);
        }
    }
    maker_list_price(model_id, peak_provider_hint)
}

/// 按模型本身（官方制造方优先 + `modelsdev.json` 内嵌快照）查官方标准价。
pub fn maker_list_price(model_id: &str, peak_provider_hint: Option<&str>) -> Option<ModelPrice> {
    let idx = ensure_loaded();
    let candidates = candidate_keys(model_id);
    for cand in &candidates {
        if let Some(price) = idx.makers.get(cand) {
            let mut resolved = price.clone();
            resolved.apply_one_hour_for(model_id);
            if let Some(pid) = peak_provider_hint {
                let peak = peak_kind_for(pid);
                if !peak.is_empty() {
                    resolved.peak = peak.to_string();
                }
            }
            return Some(resolved);
        }
    }
    // 回落到随二进制打包的精简快照 `modelsdev.json` / 网络 `modelsDevCatalog`（忽略全 0 占位价）
    for cand in &candidates {
        if let Some(record) = snapshot::lookup(cand) {
            if let Some(mut price) = record.cost.filter(|p| !p.is_zero()) {
                price.apply_one_hour_for(model_id);
                if let Some(pid) = peak_provider_hint {
                    let peak = peak_kind_for(pid);
                    if !peak.is_empty() {
                        price.peak = peak.to_string();
                    }
                }
                return Some(price);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn build_index_prefers_official_usd_labs_over_cn_or_resellers() {
        let root = json!({
            "adzuki": {
                "models": {
                    "bytedance-seed/doubao-seed-2.1-pro": {
                        "canonical_model_id": "bytedance-seed/doubao-seed-2.1-pro",
                        "cost": { "input": 1.7143, "output": 8.5714 }
                    }
                }
            },
            "volcengine": {
                "models": {
                    "doubao-seed-2.1-pro": {
                        "canonical_model_id": "bytedance-seed/doubao-seed-2.1-pro",
                        "cost": { "input": 0.8906, "output": 4.45301 }
                    }
                }
            },
            "zhipuai": {
                "models": {
                    "glm-5.3": {
                        "canonical_model_id": "zhipuai/glm-5.3",
                        "cost": { "input": 1.19516, "output": 4.18306 }
                    }
                }
            },
            "zai": {
                "models": {
                    "glm-5.3": {
                        "canonical_model_id": "zhipuai/glm-5.3",
                        "cost": { "input": 1.0, "output": 3.2 }
                    }
                }
            }
        });
        let cached = extract_compact_catalog(&root).expect("catalog");
        let built = build_index(&cached);
        let doubao = built.makers.get("doubaoseed21pro").expect("doubao");
        assert!((doubao.input - 0.8906).abs() < 1e-6);
        let glm = built.makers.get("glm53").expect("glm");
        assert!((glm.input - 1.0).abs() < 1e-6);
    }

    #[test]
    fn build_index_ignores_plan_providers_and_unpriced_zero_entries() {
        let root = json!({
            "zhipuai-coding-plan": {
                "models": {
                    "glm-5.4": {
                        "canonical_model_id": "zhipuai/glm-5.4",
                        "cost": { "input": 0.0, "output": 0.0 }
                    }
                }
            },
            "alibaba-coding-plan-cn": {
                "models": {
                    "qwen-future": {
                        "canonical_model_id": "alibaba/qwen-future",
                        "cost": { "input": 0.0, "output": 0.0 }
                    }
                }
            },
            "tencent-token-plan": {
                "models": {
                    "glm-5.4": {
                        "canonical_model_id": "zhipuai/glm-5.4",
                        "cost": { "input": 1.19, "output": 4.19 }
                    }
                }
            },
            "google": {
                "models": {
                    "lyria-3-pro-preview": {
                        "canonical_model_id": "google/lyria-3-pro-preview",
                        "cost": { "input": 0.0, "output": 0.0 }
                    }
                }
            },
            "openrouter": {
                "models": {
                    "deepseek/deepseek-r1:free": {
                        "canonical_model_id": "deepseek/deepseek-r1",
                        "cost": { "input": 0.0, "output": 0.0 }
                    }
                }
            }
        });
        let cached = extract_compact_catalog(&root).expect("catalog");
        let built = build_index(&cached);
        assert!(built.makers.get("glm54").is_none());
        assert!(built.makers.get("qwenfuture").is_none());
        assert!(built.makers.get("lyria3propreview").is_none());
        assert!(built.makers.get("deepseekr1").is_none());
        assert!(built.by_provider.get("google").and_then(|m| m.get("lyria-3-pro-preview")).is_none());
        assert!(built.by_provider.get("openrouter").and_then(|m| m.get("deepseek/deepseek-r1:free")).is_some());
    }

    #[test]
    fn maker_list_price_skips_zero_cost_snapshot_entries() {
        let mut checked = 0usize;
        for record in snapshot::snapshot().all_records() {
            if record.cost.as_ref().is_none_or(|price| price.is_zero()) {
                assert!(
                    maker_list_price(&record.canonical, None).is_none(),
                    "snapshot model {} without positive cost must not return maker list price",
                    record.canonical
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "snapshot should contain at least one unpriced model");
    }

    #[test]
    fn domestic_token_plan_catalog_aliases_resolve_to_cn_providers() {
        assert_eq!(custom_provider_catalog_aliases_from_meta("alitp-cn", ""), vec!["alibaba-cn"]);
        assert_eq!(
            custom_provider_catalog_aliases_from_meta("tencent-tokenplan-cn", ""),
            vec!["tencent-tokenhub-cn"]
        );
        assert_eq!(
            custom_provider_catalog_aliases_from_meta(
                "",
                "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"
            ),
            vec!["alibaba-cn"]
        );
        assert_eq!(
            custom_provider_catalog_aliases_from_meta("", "https://tokenhub.tencentmaas.com/plan/v3"),
            vec!["tencent-tokenhub-cn"]
        );
    }
}

/// 列出可作为「参考模型」的已定价模型清单，供前端选择器联想（按快照版本号缓存，避免每次请求全量重扫）。
pub fn reference_model_suggestions() -> Arc<Vec<String>> {
    static CACHE: OnceLock<std::sync::Mutex<(u64, Arc<Vec<String>>)>> = OnceLock::new();
    let snap = snapshot::snapshot();
    let rev = snap.revision();
    let lock = CACHE.get_or_init(|| std::sync::Mutex::new((0, Arc::new(Vec::new()))));
    if let Ok(guard) = lock.lock() {
        if guard.0 == rev {
            return Arc::clone(&guard.1);
        }
    }
    let mut set = std::collections::BTreeSet::new();
    for record in snap.all_records() {
        if record.cost.as_ref().is_some_and(|p| !p.is_zero()) {
            set.insert(bare_id(&record.canonical));
        }
    }
    let built = Arc::new(set.into_iter().collect::<Vec<_>>());
    let mut guard = match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.0 == rev {
        return Arc::clone(&guard.1);
    }
    *guard = (rev, Arc::clone(&built));
    built
}
