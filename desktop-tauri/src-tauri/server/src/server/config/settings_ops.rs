use serde_json::{Map, Value};

use super::*;

// ─── 调试模式（debugMode）────────────────────────────────────

/// 写入调试模式档位（关闭 / 仅错误 / 全部）。
///
/// 与 `set_retry` 同一模式：内存快照与 raw 底稿一起改 —— 前者让下一个请求
/// 立刻用新值（转发层逐请求读快照），后者保证写盘时不吃掉 config.json 里的
/// 其它字段。返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_debug_mode_level(mode: DebugMode) -> bool {
    update_single_key(KEY_DEBUG_MODE, false, |config| {
        config
            .raw
            .insert(KEY_DEBUG_MODE.to_string(), mode.to_config_value());
        config.debug_mode = mode;
    })
}

/// 兼容旧布尔入口：`true` → `All`，`false` → `Off`。
#[allow(dead_code)]
pub fn set_debug_mode(enabled: bool) -> bool {
    set_debug_mode_level(if enabled { DebugMode::All } else { DebugMode::Off })
}

// ─── 出站指纹脱敏（sanitizeBlacklistFingerprints）─────────────

/// 写入出站指纹脱敏开关。
///
/// 与 `set_debug_mode` 同一模式：内存快照与 raw 底稿一起改 —— 前者让下一个请求
/// 立刻用新值（转发层逐请求读快照），后者保证写盘时不吃掉 config.json 里的
/// 其它字段。返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_sanitize_fingerprints(enabled: bool) -> bool {
    set_sanitize_settings(SanitizePatch {
        enabled: Some(enabled),
        ..Default::default()
    })
}

// ─── 开发者角色兼容（developerRoleCompat）────────────────────

/// 写入开发者角色兼容开关。
///
/// 与 `set_debug_mode` 同一模式：内存快照与 raw 底稿一起改 —— 前者让下一个请求
/// 立刻用新值（转发层逐请求读快照），后者保证写盘时不吃掉 config.json 里的
/// 其它字段。返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_developer_role_compat(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_DEVELOPER_ROLE_COMPAT.to_string(), Value::Bool(enabled));
        config.developer_role_compat = enabled;
    })
}

// ─── 第三方模型回答完自动折叠过程（thirdPartyReasoningCollapse）────

/// 写入第三方模型回答完自动折叠过程开关。
///
/// 与 `set_developer_role_compat` 同一模式：内存快照与 raw 底稿一起改 ——
/// 前者让下一个请求立刻用新值（协议重建层逐请求读快照），后者保证写盘时
/// 不吃掉配置里的其它字段。
pub fn set_third_party_reasoning_collapse(enabled: bool) -> bool {
    update(|config| {
        config.raw.insert(
            KEY_THIRD_PARTY_REASONING_COLLAPSE.to_string(),
            Value::Bool(enabled),
        );
        config.third_party_reasoning_collapse = enabled;
    })
}

// ─── Cline 伪装头覆盖表（clineUpstreamHeaders）────────────────

/// 写入 Cline 伪装头的**整份覆盖表**（PUT 语义 = 整体替换）。
///
/// 与 `set_debug_mode` 同一模式：内存快照与 raw 底稿一起改 —— 前者让下一个
/// 请求立刻用新值（适配器逐请求读快照），后者保证写盘时不吃掉配置里的
/// 其它字段。空表 = 清掉所有覆盖（全部回落默认值）。调用方（`api::cline_headers`）
/// 负责入参校验（键非空、值是字符串、数量与长度有界）。
pub fn set_cline_upstream_headers(overrides: std::collections::BTreeMap<String, String>) -> bool {
    let value = Value::Object(
        overrides
            .iter()
            .map(|(key, text)| (key.clone(), Value::String(text.clone())))
            .collect(),
    );
    update(|config| {
        config
            .raw
            .insert(KEY_CLINE_UPSTREAM_HEADERS.to_string(), value.clone());
        config.cline_upstream_headers = overrides;
    })
}

// ─── 网关面跨域访问（corsEnabled）───────────────────────────

/// 写入网关面跨域访问开关（设置页「安全 → 网关跨域访问」）。
///
/// 与 `set_sanitize_fingerprints` 同一模式：内存立即生效（CORS 中间件逐请求读
/// 快照，改完下一个请求就用新行为，不重启进程），写盘时不吃掉 config.json 里的
/// 其它字段。
pub fn set_cors_enabled(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_CORS_ENABLED.to_string(), Value::Bool(enabled));
        config.cors_enabled = enabled;
    })
}

/// 写入配额查询 API 开关；内存立即生效，写盘失败时本次运行内仍生效。
pub fn set_quota_api_enabled(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_QUOTA_API_ENABLED.to_string(), Value::Bool(enabled));
        config.quota_api_enabled = enabled;
    })
}

/// 写入 `allowApiKeyManagement` 开关；内存立即生效，环境变量若设置了覆写仍以环境变量为准。
pub fn set_allow_api_key_management(enabled: bool) -> bool {
    update(|config| {
        config.raw.insert(
            KEY_ALLOW_API_KEY_MANAGEMENT.to_string(),
            Value::Bool(enabled),
        );
        config.allow_api_key_management = enabled;
    })
}

/// 写入 AI 助手配置（整块替换）。
///
/// 与其它 setter 同一模式：内存快照立即生效（下一个对话请求就用新值），raw 底稿
/// 一起改保证写盘不吃掉其它键。返回 `false` 只表示**落库失败**（本次运行内仍生效）。
pub fn set_assistant_config(config: AssistantConfig) -> bool {
    let value = config.to_value();
    update(|current| {
        current
            .raw
            .insert(KEY_ASSISTANT_CONFIG.to_string(), value);
        current.assistant = config;
    })
}

// ─── 保活换行丢弃（stripNewlineKeepalive）───────────────────

/// 写入「丢弃保活换行分片」开关。
///
/// 与 `set_sanitize_fingerprints` 同一模式：内存快照立即生效（下一个请求的
/// 策略装配就用新值），raw 底稿一起改保证写盘不吃掉其它键。开与关都记一条
/// 事件日志（见调用点）—— 开的那一刻起，下发帧不再是上游原样的字节，
/// 这件事必须在日志里查得到。
pub fn set_strip_newline_keepalive(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_STRIP_NEWLINE_KEEPALIVE.to_string(), Value::Bool(enabled));
        config.strip_newline_keepalive = enabled;
    })
}

// ─── 长度截断的自动续写（autoContinue / autoContinueMaxRounds）────

/// 自动续写两项的**唯一**落盘路径：`None` = 该项不动。
///
/// 与 `set_retention` / `set_routing` 同一模式：内存快照与 raw 底稿一起改 ——
/// 前者让下一个请求立刻用新值（转发层逐请求读快照），后者保证写盘时不吃掉
/// 配置里的其它字段。
///
/// ── 为什么两个公开 setter 都要经过这里 ──────────────────────
/// 一次 PUT 若拆成两次 `update()`，就是两次「读底稿 → 整份落盘」，中间那次
/// 失败会留下「开关已开、上限还是旧值」的半套状态，而这两项要一起读才有意义；
/// 单项写也只让「一次请求写几项」这件事散落在调用方。本函数一次写完，
/// `set_auto_continue` / `set_auto_continue_max_rounds` 是它的两个单项投影。
///
/// 调用方（`api::auto_continue` 与两个公开 setter 的使用者）**必须先校验范围**：
/// 本函数按「已合法」处理，越界值会被 `auto_continue_rounds_from` 的回读逻辑
/// 丢弃（那会让用户以为设置生效了）。
pub fn set_auto_continue_patch(patch: AutoContinuePatch) -> bool {
    update(|config| {
        if let Some(enabled) = patch.enabled {
            config
                .raw
                .insert(KEY_AUTO_CONTINUE.to_string(), Value::Bool(enabled));
            config.auto_continue = enabled;
        }
        if let Some(rounds) = patch.max_rounds {
            config
                .raw
                .insert(KEY_AUTO_CONTINUE_MAX_ROUNDS.to_string(), Value::from(rounds));
            config.auto_continue_max_rounds = rounds;
        }
    })
}

/// 写入「长度截断自动续写」开关。
///
/// 与 `set_strip_newline_keepalive` 同一模式（内存立即生效 + raw 底稿一起改），
/// 开与关都记一条事件日志（见调用点）：开的那一刻起，一次客户端请求可能对应
/// 多次上游往返、多花一份额度，这件事必须在日志里查得到。
pub fn set_auto_continue(enabled: bool) -> bool {
    set_auto_continue_patch(AutoContinuePatch {
        enabled: Some(enabled),
        max_rounds: None,
    })
}

/// 写入续写的轮数上限（`1..=8`，调用方须已校验）。
///
/// 与 [`set_auto_continue_patch`] 同一模式；单独留这个入口是给转发侧与脚本
/// 场景（只想调预算、不想碰开关），语义与 PUT 里带上
/// `autoContinueMaxRounds` 一项完全相同 —— 走的是同一条落盘路径。
pub fn set_auto_continue_max_rounds(rounds: i64) -> bool {
    set_auto_continue_patch(AutoContinuePatch {
        enabled: None,
        max_rounds: Some(rounds),
    })
}

/// 机器人校验分端开关的取值：分端键 → 旧单开关 → 环境变量兜底。
///
/// 旧单开关只当「默认值」用，不参与写入 —— 分端键一旦写过，它就不再影响
/// 这一端。这样升级前后的行为连续（老用户关着就还是关着），而用户在新界面
/// 里改某一端时也不会顺手把另一端改掉。
pub(super) fn captcha_switch_from(
    raw: &serde_json::Map<String, Value>,
    key: &str,
    fallback: bool,
) -> bool {
    raw.get(key)
        .and_then(Value::as_bool)
        .or_else(|| raw.get(KEY_CAPTCHA_ENABLED).and_then(Value::as_bool))
        .unwrap_or(fallback)
}

/// 写入机器人校验开关（设置页「账户 → 机器人校验」）。
///
/// `desktop = None` 表示不改桌面端那一项（PUT 允许部分字段）。两端同时改变时
/// 一次落盘、一次刷新内存快照 —— 分两次写会出现「桌面端已开、网页端还没开」
/// 的中间态被某个并发登录请求读到。
///
/// 与 `set_sanitize_fingerprints` 同一模式：内存立即生效（登录 / 注册端点
/// 逐请求读快照），写盘时不吃掉 config.json 里的其它字段。
pub fn set_captcha_patch(desktop: Option<bool>, web: Option<bool>) -> bool {
    if desktop.is_none() && web.is_none() {
        return true;
    }
    update(|config| {
        if let Some(enabled) = desktop {
            config
                .raw
                .insert(KEY_CAPTCHA_DESKTOP.to_string(), Value::Bool(enabled));
            config.captcha_desktop = enabled;
        }
        if let Some(enabled) = web {
            config
                .raw
                .insert(KEY_CAPTCHA_WEB.to_string(), Value::Bool(enabled));
            config.captcha_web = enabled;
        }
    })
}

/// 写入 models.dev 模型元数据开关（设置页「通用 → models.dev 模型元数据」）。
///
/// 与 `set_captcha_enabled` 同一模式：内存立即生效（下次刷新发起时读它），
/// 写盘时不吃掉 config.json 里的其它字段。**不清理已装载的索引**：关闭的含义是
/// 「别再联网拉了」，不是「把已经拿到的元数据扔掉」（见 `KEY_MODELS_DEV_ENABLED`）。
pub fn set_models_dev_enabled(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_MODELS_DEV_ENABLED.to_string(), Value::Bool(enabled));
        config.models_dev_enabled = enabled;
    })
}

// ─── 更新出网线路（updateProxy）─────────────────────────────

/// 只取「软件更新」出网线路的轻量读取（**不克隆整份 raw**）。
///
/// 检查与下载各只在**发起时**读一次（低频），但同样不必为它克隆整份
/// `raw` Map —— 读锁取那一个字段即可。未初始化时给 None（直连）。
pub fn update_proxy() -> Option<Value> {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.update_proxy.clone();
        }
    }
    None
}

/// 写入「软件更新」的出网线路（None = 直连）。
///
/// 值由调用方先归一（`api::update` 走 `normalize_account_proxy`），这里不做
/// 二次校验 —— 解析失败（出口后来被删 / 被禁）由读取方明确报错，不能静默
/// 改走直连（见 `core::update::client`）。
/// 与 `set_sanitize_fingerprints` 同一模式：内存立即生效（下一次检查 / 下载
/// 就用新线路，含定时任务，不必重启进程），写盘时不吃掉其它字段。
pub fn set_update_proxy(proxy: Option<Value>) -> bool {
    update(move |config| {
        match proxy.clone() {
            Some(value) => {
                config.raw.insert(KEY_UPDATE_PROXY.to_string(), value);
                config.update_proxy = proxy.clone();
            }
            None => {
                // 直连**删掉键**而不是写 null：与 set_api_key(None) 同一语义，
                // 配置里不留没意义的空值（读侧也按缺省 = 直连处理）
                config.raw.remove(KEY_UPDATE_PROXY);
                config.update_proxy = None;
            }
        }
    })
}

// ─── 系统提示词（promptMode / promptFile / promptText）──────────

/// 写入系统提示词设置（模式 + 文件 + 界面正文），并**按新值重新解析一遍生效文本**。
///
/// 与 `set_sanitize_fingerprints` 同一模式，但多一步：写完键之后重跑一次
/// [`prompt_from`]。只改字段不重解析会出现「模式换了、`text` 还是上一份」的
/// 静默错配（`custom` 模式却拿着空文本 = 什么都不做），而重解析顺带把
/// 「文件此刻读不到」的原因一起刷新 —— 用户改完路径立刻能在界面上看到结果。
///
/// `file` / `inline` 为空串/None 时**删掉对应的键**（而不是写空串）：与
/// `set_api_key(None)` 同一语义，配置里不留下没意义的空值。两者互不影响 ——
/// 清掉界面正文之后，提示词文件（若配了）立刻接管。
///
/// 返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_prompt(
    mode: crate::server::core::prompt::PromptMode,
    file: Option<String>,
    inline: Option<String>,
) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_PROMPT_MODE.to_string(), Value::String(mode.as_str().to_string()));
        match file.filter(|text| !text.trim().is_empty()) {
            Some(path) => {
                config
                    .raw
                    .insert(KEY_PROMPT_FILE.to_string(), Value::String(path));
            }
            None => {
                config.raw.remove(KEY_PROMPT_FILE);
            }
        }
        match inline.filter(|text| !text.trim().is_empty()) {
            Some(text) => {
                config
                    .raw
                    .insert(KEY_PROMPT_TEXT.to_string(), Value::String(text));
            }
            None => {
                config.raw.remove(KEY_PROMPT_TEXT);
            }
        }
        config.prompt = prompt_from(&config.raw);
    })
}

/// 写入/删除**某一家**的提示词覆盖，并重跑一次解析（与 [`set_prompt`] 同一理由：
/// 只改字段不重解析会出现「模式换了、`text` 还是上一份」的静默错配）。
///
/// `patch` 为 `None` = **删掉这一家**（回落全局默认，配置里不留空壳对象）；
/// 为 `Some(ProviderPromptPatch)` = 写入这一家（`file` / `inline` 为空串/None =
/// 用内置默认提示词；`gateway` 见那个类型的字段说明）。
///
/// 返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_prompt_provider(provider_id: &str, patch: Option<ProviderPromptPatch>) -> bool {
    let id = provider_id.trim().to_string();
    if id.is_empty() {
        return false;
    }
    update(|config| {
        // 先把这一家的旧值抹掉，再按 patch 决定写不写 —— 两条分支合成一处，
        // 不会出现「删了键但 map 里还留着」这类不一致
        let mut entry = config
            .raw
            .get(KEY_PROMPT_PROVIDERS)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        entry.remove(&id);
        if let Some(patch) = patch {
            let mut one = Map::new();
            one.insert(
                KEY_PROMPT_MODE.to_string(),
                Value::String(patch.mode.as_str().to_string()),
            );
            if let Some(path) = patch.file.filter(|text| !text.trim().is_empty()) {
                one.insert(KEY_PROMPT_FILE.to_string(), Value::String(path));
            }
            if let Some(text) = patch.inline.filter(|text| !text.trim().is_empty()) {
                one.insert(KEY_PROMPT_TEXT.to_string(), Value::String(text));
            }
            entry.insert(id.clone(), Value::Object(one));
        }
        // 一家都不剩时把整个键删掉：配置里不留下没意义的空对象
        // （与 `set_prompt` 对空文件路径的处理同一取向）
        if entry.is_empty() {
            config.raw.remove(KEY_PROMPT_PROVIDERS);
        } else {
            config
                .raw
                .insert(KEY_PROMPT_PROVIDERS.to_string(), Value::Object(entry));
        }
        config.prompt = prompt_from(&config.raw);
    })
}

/// WorkBuddy 拆家迁移（2026-10）的**一次性标记**（config 顶层键）。
///
/// ── 为什么这几条迁移需要一个标记（与 `migrate_cline_split` 的差别）────
/// Cline 那次是**改名**：旧键改完就不存在了，天然只命中一次。WorkBuddy 拆家
/// 涉及的三条都是**复制**（模型规则、网关 Key 白名单、按家提示词覆盖）：
/// 「一边有、另一边没有就补一份」这种判据在拆家之后**一直成立** —— 用户之后
/// 在国内版新做的一次启停、新建的一把限了 workbuddy 的 Key、新配的一段提示词，
/// 都会在下次启动被镜像到国际版，反复覆盖用户的明确意图。
///
/// 因此三条迁移共用一个标记、由 `account_bootstrap` 统一编排（见那里的调用点）：
/// 处理过一次就不再回头，与 `raccoonImported` / `autoclawImported` 那几个
/// 一次性导入标记同一模式。
///
/// 它是**配置键**而不是 `db::schema::RESERVED_KV_KEYS` 里的保留键：那一张表
/// 是「不归配置管的零散状态」，本键由配置 API 读写。
const WORKBUDDY_SPLIT_FLAG: &str = "workbuddySplitMigrated";

/// 本机是否已经处理过 WorkBuddy 拆家的存量迁移
pub fn workbuddy_split_migrated() -> bool {
    current()
        .raw()
        .get(WORKBUDDY_SPLIT_FLAG)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 写下「拆家迁移已处理」的标记。
///
/// **无论有没有可迁移的内容都要写**（全新安装也一样）：没有可继承的东西不代表
/// 没处理过 —— 不写的话，用户之后配置国内版时那三条复制型迁移会突然把那些
/// 配置镜像过去（正是本标记要防的事）。
///
/// 唯一**不**写的场合是规则迁移没落盘（见 `account_bootstrap` 的调用点）：
/// 那时下次启动重来一次比停在半迁移状态安全。
pub fn mark_workbuddy_split_migrated() -> bool {
    update_raw_field(WORKBUDDY_SPLIT_FLAG, Value::Bool(true))
}

/// Cline 拆池迁移的一次性标记（config 顶层键）。
///
/// 历史版内置 Cline 拆成 `cline-free` / `cline-pass` 后，旧 id `"cline"` 被插件生态
/// 重新使用。如果每次启动都无条件把 `provider == "cline"` 迁走，Cline 插件的账号与
/// 模型规则会在每次重启/升级时反复被改写到 `cline-pass` 并隐藏（issue #942）。
/// 与 [`WORKBUDDY_SPLIT_FLAG`] 同模式：由 `account_bootstrap` 统一编排，处理一次后
/// 写下标记，后续启动不再触发。
const CLINE_SPLIT_FLAG: &str = "clineSplitMigrated";

/// 本机是否已经处理过 Cline 拆池的存量迁移
pub fn cline_split_migrated() -> bool {
    current()
        .raw()
        .get(CLINE_SPLIT_FLAG)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 写下「Cline 拆池迁移已处理」的一次性标记。
pub fn mark_cline_split_migrated() -> bool {
    update_raw_field(CLINE_SPLIT_FLAG, Value::Bool(true))
}

/// WorkBuddy 拆家（2026-10）的提示词覆盖同步：把 `promptProviders.workbuddy`
/// **原样复制**一份给 `workbuddy-intl`。
///
/// ── 为什么必须做（不做的后果是静默失效）──────────────────────
/// 拆家前 `workbuddy` 这一个 id 覆盖两个站点，因此「给 WorkBuddy 单独配一段
/// 提示词 / 切成替换或追加模式」的用户设置本来对两地都生效。拆家后国际版是
/// 另一个 id：不复制的话，那些设置对国际版**静默回落到全局默认**
/// （多半是 passthrough），而这条设置最常见的用途恰恰是绕开 system 指纹拦截
/// —— 症状是「国内版不撞 11-128、国际版又撞了」，用户完全想不到要去设置页
/// 给另一家再配一遍。
///
/// ── 为什么是复制而不是搬（与 `migrate_cline_split` 的差别）──────
/// 旧 id `workbuddy` 仍然存在（它就是国内版），搬走会把国内版的配置清空。
///
/// ── 实现口径 ────────────────────────────────────────────────
/// 值**逐字复制**（不解析再重建）：这一项的形状由 `api::prompt` 的写侧校验，
/// 这里只搬字节，任何重建都可能丢掉将来新增的键。没有 `workbuddy` 条目时
/// 不写（不凭空造一个空壳）。
///
/// **只跑一次**：调用点（`account_bootstrap`）把它与另外两条拆家迁移放在同一个
/// 一次性标记之下 —— 复制类迁移不能每次启动都跑，那会把用户拆家之后给国内版
/// 新配的提示词反复镜像给国际版（完整理由见 [`WORKBUDDY_SPLIT_FLAG`]）。
pub fn migrate_workbuddy_split_prompt_providers() -> Option<String> {
    let intl = crate::server::core::providers::workbuddy::Region::Intl.provider_id();
    let mut summary: Option<String> = None;
    update(|config| {
        let table = config
            .raw
            .get(KEY_PROMPT_PROVIDERS)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if table.contains_key(intl) {
            return;
        }
        let Some(inherited) = table.get("workbuddy").cloned() else {
            return;
        };
        let mut next = table;
        next.insert(intl.to_string(), inherited);
        config
            .raw
            .insert(KEY_PROMPT_PROVIDERS.to_string(), Value::Object(next));
        config.prompt = prompt_from(&config.raw);
        summary = Some(format!(
            "💬 已把 WorkBuddy 的提示词覆盖同步给国际版（拆家前它对两地都生效，设置口径保持不变）：{intl}"
        ));
    });
    summary
}

/// 写**某一家**的网关自带提示词**正文覆盖**（`None` = 删键、回到官方原文）。
///
/// 与 [`set_prompt_gateway`]（装不装）分开两张表：改文本与拨开关互不牵连 ——
/// 用户在编辑框里删掉自己那段、想回到官方原文时，不该顺手把开关也拨回去。
/// 空段**不写进配置**（读侧按「这段没配」用官方原文），于是「只改了身份句」
/// 在配置里就是一条只带 `identity` 的项，一眼看得出改的是哪一段。
/// 返回是否落盘成功（失败时内存仍已更新，见调用点）。
pub fn set_prompt_gateway_text(
    provider_id: &str,
    blocks: Option<crate::server::core::prompt::GatewayBlocks>,
) -> bool {
    let id = provider_id.trim().to_string();
    if id.is_empty() {
        return false;
    }
    update(|config| {
        let mut table = config
            .raw
            .get(KEY_PROMPT_GATEWAY_TEXT)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        table.remove(&id);
        if let Some(blocks) = blocks.filter(|blocks| !blocks.is_empty()) {
            let mut one = Map::new();
            for field in crate::server::core::prompt::GatewayBlocks::FIELDS {
                let text = blocks.get(field);
                if !text.trim().is_empty() {
                    one.insert(field.to_string(), Value::String(text.to_string()));
                }
            }
            table.insert(id.clone(), Value::Object(one));
        }
        if table.is_empty() {
            config.raw.remove(KEY_PROMPT_GATEWAY_TEXT);
        } else {
            config
                .raw
                .insert(KEY_PROMPT_GATEWAY_TEXT.to_string(), Value::Object(table));
        }
        config.prompt = prompt_from(&config.raw);
    })
}

/// 写**某一家**的网关自带提示词开关（`None` = 删键、回到默认「装」）。
///
/// 与 [`set_prompt_provider`] 分开的理由见 `KEY_PROMPT_GATEWAY` 的说明：
/// 拨一下开关不该顺带把这家的模式 / 文件钉成显式值。返回是否落盘成功
/// （失败时内存仍已更新，见调用点）。
pub fn set_prompt_gateway(provider_id: &str, flag: Option<bool>) -> bool {
    let id = provider_id.trim().to_string();
    if id.is_empty() {
        return false;
    }
    update(|config| {
        let mut table = config
            .raw
            .get(KEY_PROMPT_GATEWAY)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        match flag {
            Some(value) => {
                table.insert(id.clone(), Value::Bool(value));
            }
            None => {
                table.remove(&id);
            }
        }
        if table.is_empty() {
            config.raw.remove(KEY_PROMPT_GATEWAY);
        } else {
            config
                .raw
                .insert(KEY_PROMPT_GATEWAY.to_string(), Value::Object(table));
        }
        // 解析复用同一入口：`gateway` 与 `providers` 一起刷新，不会出现
        // 「一个键更新了、另一个还是上一次解析结果」的静默错配
        config.prompt = prompt_from(&config.raw);
    })
}

// ─── 数据保存目录（logDir / requestStatsDir / debugDir）────────//
// ── 为什么这里**只剩读**，没有对应的写函数（T8 收尾的一处）──────
// 三个键在数据全部进统一库之后**失去了消费方**：日志、请求统计、调试报文都
// 落在 `{config_dir}/agent2api.db` 里，不再有「各自的保存目录」。曾经的那个
// 写入口 `set_storage_dir(key, dir)` 是给设置页三个「更改…」按钮用的，
// 而它现在**一个调用方都没有**（那三个按钮已随单页改成只读而删除），
// 于是整体删掉 —— 留一个没人调用的写函数，下次有人读到它只会以为
// 「保存位置还能改」，然后发现改完什么都不会发生。
//
// 那为什么 `storage_dirs()` 与三个键常量**必须保留**：它们还有真实消费者，
// 而且是**迁移项** —— `db::migrate` 的 `logs` / `requests` / `debug` 三项要
// 用 `storage_dirs()` 去**用户当年自定义过的目录**里找旧文件（见那三项的
// `legacy_file`）。用户升级前的 `logDir: "D:\\logs"` 正是那批历史数据的所在，
// 少了这条读取，那三个目录里的旧数据就永远找不到（迁移会以为「没有旧文件」，
// 而用户会在界面上看到「已升级」却发现日志全空了）。
//
// 一句话总结这个不对称：**读是历史数据的入口，写是已经不存在的功能**。
// 将来若真的支持「更换数据库位置」，那应该是「新建库 + 导入 + 切配置目录」，
// 而不是把某一个键改个值 —— 所以那时也不该把这个写函数拿回来。
