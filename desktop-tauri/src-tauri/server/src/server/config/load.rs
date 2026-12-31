use std::path::PathBuf;

use serde_json::{Map, Value};

use super::parse::*;
use super::*;

/// 「壳读 key」与「服务端读 key」仍指向同一个目录，改路径只需改 paths 一处。
pub fn config_dir() -> PathBuf {
    crate::paths::config_dir()
}

/// config.json 的完整路径
pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

/// 旧版配置目录名（仅用于一次性目录迁移）。
///
/// **这是全仓唯一一处允许出现 `.workbuddy-proxy` 字面量的地方** ——
/// 别处的路径一律走 `config_dir()`（事实来源在 `gateway::config_dir`），
/// 否则改名会出现两套口径。
const LEGACY_DIR_NAME: &str = ".workbuddy-proxy";

/// 旧版配置目录的完整路径（`{用户主目录}/.workbuddy-proxy`），供迁移使用。
pub(crate) fn legacy_config_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(LEGACY_DIR_NAME)
}

// 迁移本身（唯一入口 `config_migration::migrate_config_dir`）在
// `server/config_migration.rs`；本模块只提供上面这个旧目录路径，
// 保证 `.workbuddy-proxy` 字面量全仓只有一处。

/// 读磁盘上残留的 `providerRoute` 覆盖值：`[(providerId, 优先级)]`，只含文件里
/// 写了合法数字的那些键。账号存储把「按家分队」的旧号码合并成全局队列时，
/// 用它还原旧版的实际跨家顺序（缺省的家按注册表顺序，见 `store_admin`）。
///
/// 直接读盘而不走内存快照：这是启动期一次性的低频调用，且账号迁移可能早于
/// `config::init`，读盘最不依赖初始化顺序。
pub fn legacy_provider_route() -> Vec<(String, u32)> {
    let raw = read_raw();
    let Some(Value::Object(table)) = raw.get(KEY_PROVIDER_ROUTE) else {
        return Vec::new();
    };
    table
        .iter()
        .filter_map(|(id, value)| number_u32(value).map(|rank| (id.clone(), rank)))
        .collect()
}

/// JSON 值 → u32：数字（含整值浮点）/ 数字字符串，负数与非有限值不认。
fn number_u32(value: &Value) -> Option<u32> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    Some(number.min(u32::MAX as f64) as u32)
}

/// 读配置底稿：优先统一库，**必要时回落旧文件**。
///
/// ── 为什么需要回落（时序：先有鸡还是先有蛋）─────────────────
/// `config::init()` 在 `bootstrap` 里**早于** `Db::open` 被调用，而且它必须
/// 早：`db::migrate` 的 `import_logs` / `import_requests` / `import_debug`
/// 三项要读 `storage_dirs()`（旧文件的候选目录）与 `retention_settings()`
/// （日志裁剪天数），两者都来自配置快照。顺序反了，那三项就会拿默认目录去找
/// 旧文件（找不到 → 用户的日志永远留在旧文件里）并按默认 30 天裁一次日志
/// （**不可逆地把长保留期的旧日志裁掉**）。所以配置快照必须在迁移之前就位。
/// 但配置在库里，而库要 `Db::open` 之后才存在 —— 这就是那个循环。
///
/// 解法是**读路径分流**，不是改顺序：
///   - `db` 已装入 → 从库读（正常路径，唯一的真相来源）；
///   - `db` 未装入 / 库不可用 / **迁移还没跑过** → 回落读旧
///     `{config_dir}/config.json`，与改造前的行为逐字相同。
/// 第三条是关键：全新安装时库里没有配置，回落读到的是空对象（旧文件也不存在），
/// 与改造前一致；老用户升级后第一次启动时，回落读到的是他真正的旧配置 ——
/// 于是迁移项还没跑，快照里已经是正确的值，日志裁剪天数、旧文件目录全都对。
/// 迁移把旧文件搬进库并改名成 `.migrated` 之后，回落这一路自然失效
/// （文件没了），下次启动就走库那条路。
///
/// 为什么用「标记键」而不是「库里有没有配置键」判断要不要回落：运行期写一次
/// 配置就会让库里出现配置键，但**迁移还没跑**（旧文件里可能还有别的键没搬完）。
/// 标记键与迁移数据在同一个事务里落（见 `sql::import_conn`），所以「标记在」
/// 等价于「这份旧文件已经完整导入过」，是唯一可靠的判据。
/// `read_raw_checked` 的返回：区分「正常读取/未挂库」与「读库报错后的降级回落」。
pub(super) struct RawReadResult {
    pub raw: Map<String, Value>,
    pub db_read_failed: bool,
}

pub(super) fn read_raw_checked() -> RawReadResult {
    if let Some(db) = db() {
        match sql::read_snapshot(&db) {
            Ok(snap) => {
                if !snap.skipped_keys.is_empty() {
                    crate::server::logging::log(
                        "[Config]",
                        &format!(
                            "⚠️ 读取配置时跳过异常配置键: {}",
                            snap.skipped_keys.join(", ")
                        ),
                    );
                }
                // 迁移未完成：库里可能只有运行期写的零星几项，其余仍在旧文件里，
                // 因此两份都要（旧文件里的项优先，它是用户完整的旧配置）。
                // 迁移完成后（标记在）就以库为唯一真相，不再看文件。
                let raw = if snap.migrated {
                    snap.raw
                } else {
                    merge_legacy(snap.raw)
                };
                return RawReadResult {
                    raw,
                    db_read_failed: false,
                };
            }
            Err(err) => {
                crate::server::logging::log(
                    "[Config]",
                    &format!(
                        "⚠️ 从数据库读取配置失败，降级回落旧文件（已禁用整份配置删键写回）: {err}"
                    ),
                );
                return RawReadResult {
                    raw: read_legacy_file(),
                    db_read_failed: true,
                };
            }
        }
    }
    RawReadResult {
        raw: read_legacy_file(),
        db_read_failed: false,
    }
}

pub(super) fn read_raw() -> Map<String, Value> {
    read_raw_checked().raw
}

/// 读旧 `{config_dir}/config.json`（缺失 / 损坏 / 类型不符都当空对象，
/// 对应 Node 版 `loadConfig` 的 catch 分支）。
///
/// 只在两种情形被走到：`db` 未装入（启动极早期 / 库打不开），以及迁移尚未
/// 完成（此时它是用户完整旧配置的所在）。迁移完成后这个文件已被改名成
/// `.migrated`，本函数读不到东西 —— 那正是「不该再看它」的表达方式。
fn read_legacy_file() -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(config_file()) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// 合并「库里的项」与「旧文件里的项」：旧文件优先（迁移未完成时的过渡形态）。
///
/// 只有 `kv` 与旧文件同时有内容才会用到（迁移跑一半、或用户在迁移前就改过
/// 配置）。旧文件优先的理由：它是用户**完整**的那份配置，而库里的几项可能是
/// 运行期刚写进去的零散值；反过来的话，用户会发现改过的项被旧文件的值盖回去。
pub(super) fn merge_legacy(store: Map<String, Value>) -> Map<String, Value> {
    let legacy = read_legacy_file();
    if legacy.is_empty() {
        return store;
    }
    let mut merged = store;
    for (key, value) in legacy {
        merged.insert(key, value);
    }
    merged
}

/// 由磁盘内容 + 环境变量构造运行期配置（对应 Node 版 applyConfig 的优先级）
pub(super) fn build(raw: Map<String, Value>) -> RuntimeConfig {
    let retention = retention_from(&raw);
    let scheduled = scheduled_from(&raw);
    let retry = retry_from(&raw);
    let timeouts = timeouts_from(&raw);
    let queue = queue_from(&raw);
    let captcha_pool = captcha_pool_from(&raw);
    let image_compress = image_compress_from(&raw);
    let usage_schedule = usage_schedule::from_raw(&raw);
    let routing = routing_from(&raw);
    RuntimeConfig {
        // 文件里有就用文件的，否则环境变量兜底（对应 `if (config.apiKey && !opts.apiKey)`）。
        // 这里存的是**磁盘原值**：`apiKey` 从本轮改造起可能是 `enc1:` 信封（顶层旧
        // 字段的原地加密迁移见 `core::legacy_api_key`）。解开它只发生在
        // `masked_api_key` —— 为什么不在快照构建期解密，见那个函数的说明。
        api_key: string_field(&raw, "apiKey").or_else(env_api_key),
        locale: env_text("WORKBUDDY_LOCALE")
            .or_else(|| string_field(&raw, "locale"))
            .unwrap_or_else(|| DEFAULT_LOCALE.to_string()),
        default_model: env_text("WORKBUDDY_DEFAULT_MODEL").unwrap_or_else(|| DEFAULT_MODEL.to_string()),
        last_request_model: string_field(&raw, "lastRequestModel"),
        retention,
        scheduled,
        retry,
        error_policy: error_policy::from_raw(&raw),
        parallel_policy: parallel_policy::from_raw(&raw),
        timeouts,
        queue,
        captcha_pool,
        image_compress,
        usage_schedule,
        routing,
        routing_profiles: routing_profiles::from_raw(&raw),
        compact_routes: compact_routes::from_raw(&raw),
        safeguards: safeguards::from_raw(&raw),
        runtime_capacity: runtime_capacity::from_raw(&raw),
        title_routes: title_routes::from_raw(&raw),
        client_identification: client_identification::from_raw(&raw),
        vision_compat: vision_compat::from_raw(&raw),
        account_sort: account_sort::from_raw(&raw),
        provider_groups: provider_groups::from_raw(&raw),
        model_rules: std::sync::Arc::new(crate::server::core::model_rules::ModelRules::from_raw(&raw)),
        custom_providers: std::sync::Arc::new(crate::server::core::custom_providers::parse_items_from_raw(&raw)),
        log_dir: string_field(&raw, KEY_LOG_DIR),
        request_stats_dir: string_field(&raw, KEY_REQUEST_STATS_DIR),
        debug_dir: string_field(&raw, KEY_DEBUG_DIR),
        // 仅认合法布尔值与三档字符串（off / errors_only / all），写坏一律回落关闭。
        debug_mode: raw
            .get(KEY_DEBUG_MODE)
            .and_then(DebugMode::from_json)
            .unwrap_or(DebugMode::Off),
        sanitize: sanitize_config::from_raw(&raw),
        privacy: privacy_config::from_raw(&raw),
        // 只有字面 `false` 算关闭：**默认开**（缺失 → true）。改写语义无损
        // （developer 与 system 在 OpenAI 语义上等价），而默认关会让发 developer
        // 角色的客户端（新版 OpenAI SDK、Claude Code 等）一上来就撞不认识该角色
        // 的上游 —— 与 sanitize_fingerprints 同一取向：默认关的代价落在用户的
        // 第一次真实请求上。
        developer_role_compat: raw
            .get(KEY_DEVELOPER_ROLE_COMPAT)
            .and_then(Value::as_bool)
            .unwrap_or(true),
        // 只有字面 `true` 算开启：**默认关**。它改的是下发给客户端的响应字节，
        // 且只有 Codex 桌面端靠这个字段折叠过程；默认开会让所有下游都收到一个
        // 原本没有的扩展字段，代价落在用户第一次真实请求上，因此宁可显式打开。
        third_party_reasoning_collapse: raw
            .get(KEY_THIRD_PARTY_REASONING_COLLAPSE)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        // Cline 伪装头覆盖表：只收 string → string 的项（手改库写出数字/布尔
        // 值的项直接忽略 —— 头值只会是文本），缺失 = 全默认
        cline_upstream_headers: cline_headers_from(&raw),
        // 只有字面 `true` 算开启：**默认关**（缺失 → false）。开着 `*` 的网关面
        // 等于把「转发上游、消耗额度」的能力交给任何网页，所以宁可让用户显式打开
        // （见 KEY_CORS_ENABLED 的说明）；与 sanitize 的「默认开」取向相反，
        // 因为两者的默认值代价不同。
        cors_enabled: raw
            .get(KEY_CORS_ENABLED)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        quota_api_enabled: raw
            .get(KEY_QUOTA_API_ENABLED)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        allow_api_key_management: raw
            .get(KEY_ALLOW_API_KEY_MANAGEMENT)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        // AI 助手配置：容忍度与 cline_upstream_headers 一致（逐项容错、
        // 写坏不整块废掉），默认值口径见 assistant_config 模块头
        assistant: assistant_config::from_raw(&raw),
        // 只有字面 `true` 算开启：**默认关**。与 debug_mode 同一取向（两者的
        // 代价都是「多做了一件界面没说清的事」），而与 sanitize_fingerprints
        // 相反（那个默认关会让新用户一上来就撞 400）。这里默认关的理由见
        // KEY_STRIP_NEWLINE_KEEPALIVE 的文档：它会吃掉「单独成片的真换行」。
        // 配置项缺失时环境变量兜底（Docker 部署第一次启动就能开）。
        strip_newline_keepalive: raw
            .get(KEY_STRIP_NEWLINE_KEEPALIVE)
            .and_then(Value::as_bool)
            .unwrap_or_else(env_strip_newline_keepalive),
        // 只有字面 `true` / `false` 算写了这一项：**默认关**。与上面那条同一取向
        // （改的是客户端可观测的行为），而代价的方向不同：这里多打的是**上游往返**、
        // 花的是账号额度，所以更要宁可没开。取值链（文件 > 环境变量
        // `AGENT2API_AUTO_CONTINUE` > 关）在 `parse::auto_continue_from`，
        // 与下面那条同一形态 —— 本模块的分工是「读写入口」，口径在 parse.rs。
        auto_continue: auto_continue_from(&raw),
        // 轮数上限：文件的合法值 > 环境变量 `AGENT2API_AUTO_CONTINUE_MAX` > 默认 3。
        // **越界回落而不是夹紧**（与 `bounded_int_field` 全线一致）：写了 99 的人
        // 该看到自己填的 99 没生效，而不是被悄悄按到 8 —— 后者会让人以为
        // 「8 轮上限」是系统给的值。
        auto_continue_max_rounds: auto_continue_rounds_from(&raw),
        // 只有字面 `false` 算关闭：**默认开**。登录 / 注册的暴破与抢注防护
        // 宁可多一道不可少一道（见 KEY_CAPTCHA_ENABLED 的说明）。
        //
        // 取值链（分端键 → 旧单开关 → 环境变量 → 默认开）：升级前用户只改过
        // `captchaEnabled`，那个值必须同时成为两端的新默认值 —— 否则老用户
        // 关掉的开关会在升级后自己打开。`env_captcha_enabled` 仍只作最终兜底。
        captcha_desktop: captcha_switch_from(
            &raw,
            KEY_CAPTCHA_DESKTOP,
            env_captcha_enabled(),
        ),
        captcha_web: captcha_switch_from(&raw, KEY_CAPTCHA_WEB, env_captcha_enabled()),
        // 只有字面 `false` 算关闭：**默认开**（理由见 KEY_MODELS_DEV_ENABLED）。
        // 没有环境变量兜底：它不是「部署时才知道要不要开」的东西（Docker 与
        // 桌面端都一样，内嵌快照保证功能在离线时也有内容）。
        models_dev_enabled: raw
            .get(KEY_MODELS_DEV_ENABLED)
            .and_then(Value::as_bool)
            .unwrap_or(true),
        // 系统提示词：模式非法/缺失 → passthrough（默认），文件读不到 → 内置默认
        // + 一条原因（见 `prompt_from`）
        prompt: prompt_from(&raw),
        // 更新出网线路：null / 缺省都不进字段（None = 直连）
        update_proxy: raw
            .get(KEY_UPDATE_PROXY)
            .filter(|value| !value.is_null())
            .cloned(),
        update_channels: UpdateChannels::from_raw(&raw),
        raw,
    }
}

/// `clineUpstreamHeaders` 的解析：`{"<header>": "<value>"}`，只收字符串值。
///
/// 容错口径与 `gateway_text_from` 相同：值不是字符串的项**跳过不报错**
/// （头值只会是文本，手改库写出的数字/布尔没有意义），整体不是对象 = 没配。
fn cline_headers_from(raw: &Map<String, Value>) -> std::collections::BTreeMap<String, String> {
    let mut table = std::collections::BTreeMap::new();
    let Some(object) = raw.get(KEY_CLINE_UPSTREAM_HEADERS).and_then(Value::as_object) else {
        return table;
    };
    for (key, value) in object {
        if let Some(text) = value.as_str() {
            table.insert(key.trim().to_string(), text.to_string());
        }
    }
    table
}

/// 从原始配置解析系统提示词设置（**在这里就把文件读完**，见字段说明）。
///
/// 口径与既有配置一致：
///   - 模式非法 / 缺失 → `passthrough`（默认）。手改文件写坏了**不报错**，
///     与「写坏回落」的既有取向相同；走接口的非法值由 `api::prompt` 拦成 400；
///   - `passthrough`：不读文件、不加载文本（`text` 为空串，转发层据此零开销透传）；
///   - `custom` / `append`：文件非空就读它；读失败（不存在 / 非 UTF-8 / 空文件）
///     回落**内置默认**并把原因记进 `file_error` —— 桌面应用不能因为一个提示词
///     文件启动不了、也不能因此拒绝转发，而原因会显示在设置页上，用户当场能改；
///   - 文件未指定 → 内置默认。
pub(super) fn prompt_from(raw: &Map<String, Value>) -> PromptSettings {
    use crate::server::core::prompt::PromptMode;

    let mode = raw
        .get(KEY_PROMPT_MODE)
        .and_then(Value::as_str)
        .and_then(PromptMode::parse)
        .unwrap_or_default();
    let file = string_field(raw, KEY_PROMPT_FILE);
    let inline = string_field(raw, KEY_PROMPT_TEXT);
    let base = resolve_choice(mode, file, inline);
    let (rules, rules_configured, rules_error) = prompt_rules::from_raw(raw);
    PromptSettings {
        mode: base.mode,
        file: base.file,
        inline: base.inline,
        text: base.text,
        source: base.source,
        file_error: base.file_error,
        providers: providers_from(raw),
        rules,
        rules_configured,
        rules_error,
        gateway: gateway_from(raw),
        gateway_text: gateway_text_from(raw),
    }
}

/// `promptGatewayText` 的解析：`{"<providerId>": {"identity"?, "stable"?, "dynamic"?}}`。
///
/// 与 `gateway_from` 同一取向的容错：项不是对象 → 跳过这一家；段值不是字符串 →
/// 当作这段没配（用官方原文）。段名认不出（用户手写错）时**不报错也不猜** ——
/// 它只是被忽略，官方原文照旧，排障时看得见差异在哪一段。
fn gateway_text_from(
    raw: &Map<String, Value>,
) -> std::collections::BTreeMap<String, crate::server::core::prompt::GatewayBlocks> {
    let mut table = std::collections::BTreeMap::new();
    let Some(object) = raw.get(KEY_PROMPT_GATEWAY_TEXT).and_then(Value::as_object) else {
        return table;
    };
    for (id, value) in object {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let Some(entry) = value.as_object() else { continue };
        let mut blocks = crate::server::core::prompt::GatewayBlocks::default();
        for field in crate::server::core::prompt::GatewayBlocks::FIELDS {
            if let Some(text) = entry.get(field).and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    blocks.set(field, text.to_string());
                }
            }
        }
        // 三段全空 = 用户把所有覆盖都清了：配置里不留空壳（与写侧同一口径）
        if !blocks.is_empty() {
            table.insert(id.to_string(), blocks);
        }
    }
    table
}

/// `promptGateway` 的解析：`{"<providerId>": bool}`，只认**真正的布尔**。
///
/// 手改配置写成 `"false"` 这种字符串时**不猜**（`as_bool()` 只认 `true`/`false`）：
/// 猜错的方向是「用户以为关掉了、网关照样装着发出去」，而按缺失处理只是回到默认 ——
/// 相比之下，一个没生效的开关比一个静默生效的误读更容易被发现。
fn gateway_from(raw: &Map<String, Value>) -> std::collections::BTreeMap<String, bool> {
    let mut gateway = std::collections::BTreeMap::new();
    let Some(object) = raw.get(KEY_PROMPT_GATEWAY).and_then(Value::as_object) else {
        return gateway;
    };
    for (id, value) in object {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        if let Some(flag) = value.as_bool() {
            gateway.insert(id.to_string(), flag);
        }
    }
    gateway
}

/// `promptProviders` 的解析：逐家按**同一口径**解析（见 [`resolve_choice`]）。
///
/// 手改配置时的容错取向与全局键一致（写坏回落、不报错、不影响启动）：
///   · 项不是对象 → 跳过这一家（当作没配）；
///   · `mode` 缺失/非法 → 按默认 `passthrough`（与全局键同一条 `.unwrap_or_default()`）；
///   · `file` 非字符串 → 当作没配（用内置默认）；
///   · id 不是字符串 → 跳过（注册表校验留给写侧接口，读侧不认识也照样存着 ——
///     用户可能先写好配置、后加自定义提供商）。
fn providers_from(raw: &Map<String, Value>) -> std::collections::BTreeMap<String, ProviderPrompt> {
    use crate::server::core::prompt::PromptMode;

    let mut providers = std::collections::BTreeMap::new();
    let Some(object) = raw.get(KEY_PROMPT_PROVIDERS).and_then(Value::as_object) else {
        return providers;
    };
    for (id, value) in object {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let Some(entry) = value.as_object() else { continue };
        let mode = entry
            .get(KEY_PROMPT_MODE)
            .and_then(Value::as_str)
            .and_then(PromptMode::parse)
            .unwrap_or_default();
        let file = entry
            .get(KEY_PROMPT_FILE)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|text| !text.trim().is_empty());
        let inline = entry
            .get(KEY_PROMPT_TEXT)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|text| !text.trim().is_empty());
        let choice = resolve_choice(mode, file, inline);
        providers.insert(
            id.to_string(),
            ProviderPrompt {
                mode: choice.mode,
                file: choice.file,
                inline: choice.inline,
                text: choice.text,
                source: choice.source,
                file_error: choice.file_error,
            },
        );
    }
    providers
}

/// 「模式 + 文件路径 + 界面正文」→ 生效文本的**唯一解析口径**（全局默认与逐家覆盖共用）。
///
/// 四档优先级：界面正文 > 提示词文件 > 内置默认；`passthrough` 一律不读盘（也没人
/// 会读那份文本 —— 透传就是不动 system）。
///
/// `passthrough` 下**仍然把界面正文带出来**（`text` = 用户存的那份，来源仍是 `none`）：
/// 它是用户自己写下的东西，设置页的编辑框必须看得见 —— 否则「昨天保存的正文，今天
/// 打开是空的」看起来就是丢了。文件不在此列：透传不读盘这条不变（省一次 I/O，
/// 也避免界面暗示「它正在生效」）。
pub(super) fn resolve_choice(
    mode: crate::server::core::prompt::PromptMode,
    file: Option<String>,
    inline: Option<String>,
) -> ResolvedChoice {
    use crate::server::core::prompt::{PromptMode, PromptSource, BUILT_IN_PROMPT};

    if !matches!(mode, PromptMode::Custom | PromptMode::Append) {
        let stored = inline.clone().filter(|text| !text.trim().is_empty());
        return ResolvedChoice {
            mode,
            file,
            text: stored.clone().unwrap_or_default(),
            inline: stored,
            source: PromptSource::None,
            file_error: None,
        };
    }
    // 用户在界面上编辑过：以他那份为准（**不去读文件**，于是文件读不到也不再是
    // 一条告警 —— 那份文件此刻确实没在用，报一个不影响任何行为的错只会误导）
    if let Some(text) = inline.clone().filter(|text| !text.trim().is_empty()) {
        return ResolvedChoice {
            mode,
            file,
            inline: Some(text.clone()),
            text,
            source: PromptSource::Inline,
            file_error: None,
        };
    }
    let built_in = || ResolvedChoice {
        mode,
        file: file.clone(),
        inline: None,
        text: BUILT_IN_PROMPT.to_string(),
        source: PromptSource::BuiltIn,
        file_error: None,
    };
    let Some(path) = file.as_deref().map(str::trim).filter(|text| !text.is_empty()) else {
        return built_in();
    };
    match read_prompt_file(path) {
        Ok(text) => ResolvedChoice {
            mode,
            file,
            inline: None,
            text,
            source: PromptSource::File,
            file_error: None,
        },
        Err(error) => ResolvedChoice { file_error: Some(error), ..built_in() },
    }
}

/// [`resolve_choice`] 的结果（字段与 [`ProviderPrompt`] 同构，外加 mode）。
pub(super) struct ResolvedChoice {
    pub(super) mode: crate::server::core::prompt::PromptMode,
    pub(super) file: Option<String>,
    pub(super) inline: Option<String>,
    pub(super) text: String,
    pub(super) source: crate::server::core::prompt::PromptSource,
    pub(super) file_error: Option<String>,
}

/// 读提示词文件（UTF-8 文本）；`Err` 是**可直接显示给用户**的原因。
///
/// 空文件（或只有空白）算读失败：它在 `custom` 模式下等于「什么都不做」
/// （空文本被 `prompt::rewrite` 当成「不动」），静默失效比显式回落更坏 ——
/// 所以按「没配」处理，回落内置默认并说明原因。
pub fn read_prompt_file(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("提示词文件路径为空".to_string());
    }
    match std::fs::read_to_string(trimmed) {
        Ok(text) if text.trim().is_empty() => {
            Err(format!("提示词文件是空的：{trimmed}（已回落内置默认提示词）"))
        }
        Ok(text) => Ok(text),
        Err(error) => Err(format!("读不到提示词文件 {trimmed}: {error}")),
    }
}
