use serde_json::{Map, Value};

use super::parse::*;
use super::*;

/// 只取网关面跨域访问开关的轻量读取（**不克隆整份 raw**）。
///
/// 与 [`retention_settings`] 同一理由：这条判定在**每个 `/v1/*` 请求**上跑一次
/// （CORS 中间件最外层逐请求判），而 `current()` 每次都会克隆整个 `raw` Map
/// （含提示词全文那几百行）—— 为读一个布尔值付这个代价没必要。
///
/// 读的是内存快照而不是磁盘：`update()` 落盘后会同步刷新快照，所以
/// 「设置页刚保存 → 下一个请求就用新行为」成立，且不必每次读文件。
/// 未初始化（理论上只有启动极早期）时给默认值（关）。
pub fn cors_enabled() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.cors_enabled;
        }
    }
    false
}

/// 只取配额查询 API 开关的轻量读取，未初始化时默认关闭。
pub fn quota_api_enabled() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.quota_api_enabled;
        }
    }
    false
}

/// 读取环境变量 `AGENT2API_ALLOW_API_KEY_MANAGEMENT` 的覆写值（`None` = 未覆写）。
pub fn allow_api_key_management_env_override() -> Option<bool> {
    env_allow_api_key_management()
}

/// 读取持久化的 `allowApiKeyManagement` 配置值（默认 `false`）。
pub fn allow_api_key_management_configured() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.allow_api_key_management;
        }
    }
    false
}

/// 生效的 API Key 管理访问开关：环境变量覆写优先，其次取持久化配置（默认 `false`）。
pub fn allow_api_key_management() -> bool {
    allow_api_key_management_env_override()
        .unwrap_or_else(allow_api_key_management_configured)
}

pub fn debug_mode_level() -> DebugMode {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.debug_mode;
        }
    }
    DebugMode::Off
}

pub fn debug_mode_enabled() -> bool {
    debug_mode_level().is_enabled()
}

/// 只取 AI 助手配置（**不克隆整份 raw**）。
///
/// 与 [`cors_enabled`] 同一理由：助手对话入口与设置页各取一次，而 `current()`
/// 每次都会克隆整个 `raw` Map（含提示词全文那几百行）。未初始化（理论上只有
/// 启动极早期）时给 [`AssistantConfig::default`]。
pub fn assistant_config() -> AssistantConfig {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.assistant.clone();
        }
    }
    AssistantConfig::default()
}

/// 只取保留期设置的轻量读取（**不克隆整份 raw**）。
///
/// 为什么不让调用方用 `current().retention()`：保留期是在**每次写日志**
/// 上调用的（`LogStore::append` → 裁剪），而 `current()` 每次都会克隆整个
/// `raw` Map —— 热路径上没必要。这里只读锁取一个 `Copy` 值。
///
/// 读的是内存快照而不是磁盘：`update()` 落盘后会同步刷新快照，所以
/// 「设置页刚保存 → 下一次裁剪就用新值」成立，且不必每次读文件。
/// 未初始化（理论上只有启动极早期）时给默认值。
pub fn retention_settings() -> RetentionSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.retention;
        }
    }
    RetentionSettings::default()
}

/// 只取**某一家**的网关自带提示词开关（**不克隆整份 raw**）。
///
/// 为什么不走 `current().prompt_plan()`：适配器在「构造一次上游请求」时问它，
/// 而 `current()` 每次调用都克隆整个 `raw` Map（含提示词全文那几百行）——
/// 为读一个布尔值付这个代价没必要。语义与 `PromptPlan::gateway_prompt` 一致：
/// **不在表里 = true（装）**，这是本开关对存量行为的全部兼容性保证。
///
/// 未初始化（理论上只有启动极早期）时同样给 `true`。
pub fn gateway_prompt_enabled(provider_id: &str) -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config
                .prompt
                .gateway
                .get(provider_id.trim())
                .copied()
                .unwrap_or(true);
        }
    }
    true
}

/// 只取**某一家**的网关自带提示词正文覆盖（**不克隆整份 raw**）。
///
/// 与 [`gateway_prompt_enabled`] 同一取舍：适配器在构造上游请求时问它，
/// 而 `current()` 会克隆整个 `raw`。语义：**不在表里 = `None`（用官方原文）**，
/// 有值时段内空白的那些段仍由调用方逐段回落到官方原文（见
/// `core::prompt::GatewayBlocks::or`）—— 这里不做合并，只如实交出配置里存的那份。
pub fn gateway_prompt_text(
    provider_id: &str,
) -> Option<crate::server::core::prompt::GatewayBlocks> {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.prompt.gateway_text.get(provider_id.trim()).cloned();
        }
    }
    None
}

/// 只取「丢弃保活换行分片」开关的轻量读取（**不克隆整份 raw**）。
///
/// 与 `retention_settings()` 同一取舍：它在**每次装配下发策略**时读
/// （`upstream::provider_loop::frame_policy_of`，流式与非流式各一处），而
/// `current()` 每调一次就克隆整个 `raw` Map —— 热路径上没必要。
/// 未初始化（启动极早期 / 单元测试里没装配过配置）时退回环境变量，与 `current()`
/// 在同样情形下 `build(空)` 的口径一致；两边都是**默认关**：没有明确开启
/// 就不改写别人的字节。
pub fn strip_newline_keepalive() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.strip_newline_keepalive;
        }
    }
    env_strip_newline_keepalive()
}

/// 只取「第三方模型回答完自动折叠过程」开关的轻量读取（**不克隆整份 raw**）。
///
/// 与 [`strip_newline_keepalive`] 同一取舍：`/v1/responses` 每个请求在重建
/// 事件流前问一次，而 `current()` 每调一次就克隆整个 `raw`（含提示词全文），
/// 热路径上没必要。未初始化时默认关。
pub fn third_party_reasoning_collapse() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.third_party_reasoning_collapse;
        }
    }
    false
}

/// 只取「长度截断自动续写」开关的轻量读取（**不克隆整份 raw**）。
///
/// 与 [`strip_newline_keepalive`] 同一取舍：转发层**每个请求**都要问一次
/// 「这一轮要不要装成续写链」，而 `current()` 每调一次就克隆整个 `raw` Map
/// （含提示词全文那几百行）—— 热路径上没必要。
/// 未初始化（启动极早期 / 单元测试里没装配过配置）时退回环境变量，与 `current()`
/// 在同样情形下 `build(空)` 的口径一致；两边都是**默认关**：没被明确开启就不替
/// 用户多打一次上游。
pub fn auto_continue() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.auto_continue;
        }
    }
    env_auto_continue()
}

/// 只取续写轮数上限的轻量读取（**不克隆整份 raw**）。
///
/// 与 [`auto_continue`] 同一取舍（逐请求取一次，读锁取一个 `i64` 即可）。
/// 未初始化时按「文件里没这项 + 环境变量」构造（与 `current()` 的 `build(空)`
/// 同一条路径，都走 [`auto_continue_rounds_from`]），因此这里的兜底值与快照
/// 装配出来的值必然一致 —— 不会出现「启动极早期按 3 轮跑、装配完按别的跑」。
pub fn auto_continue_max_rounds() -> i64 {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.auto_continue_max_rounds;
        }
    }
    auto_continue_rounds_from(&Map::new())
}

/// 只取 models.dev 元数据开关的轻量读取（**不克隆整份 raw**）。
///
/// 与 `strip_newline_keepalive` 同一取舍：`core::model_meta::refresh` 每轮问一次，
/// 而 `current()` 每调一次就克隆整个 `raw` Map。未初始化时给 `true` —— 与
/// `build(空)` 的口径一致（这个开关**默认开**，见 `KEY_MODELS_DEV_ENABLED`）。
pub fn models_dev_enabled() -> bool {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.models_dev_enabled;
        }
    }
    true
}

/// 只取定时任务设置的轻量读取（**不克隆整份 raw**）。
///
/// 与 `retention_settings()` 同一取舍：凭证维护与模型刷新的循环**每一轮**都要
/// 问一次「现在开着吗、间隔多久」（这正是「改完设置下一轮生效」的实现方式），
/// 而 `current()` 每次都会克隆整个 `raw` Map —— 循环里没必要。
/// 读锁取一个 `Copy` 值即可。未初始化时给默认值。
pub fn scheduled_settings() -> ScheduledSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.scheduled;
        }
    }
    ScheduledSettings::default()
}

/// 只取请求重试设置的轻量读取（**不克隆整份 raw**）。
///
/// 与 `retention_settings()` 同一取舍：转发层每个失败请求都要问一次
/// 「还能重试几次、间隔多久」，而 `current()` 每次都会克隆整个 `raw` Map
/// —— 热路径上没必要。读锁取一份快照克隆（错误码名单是 `Arc`，
/// 克隆只付一次指针自增）。未初始化时给默认值。
pub fn retry_settings() -> RetrySettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.retry.clone();
        }
    }
    RetrySettings::default()
}

/// 只取 Cline 伪装头覆盖表的轻量读取（**不克隆整份 raw**）。
///
/// 与 [`gateway_prompt_enabled`] 同一取舍：Cline 适配器每次构造上游请求都要
/// 问一次「用户改了哪些头」，而 `current()` 会克隆整个 `raw` Map。返回的是
/// **覆盖表**（用户改过的键），默认值与合并语义在
/// `core::providers::cline::headers`。未初始化时给空表（= 全默认）。
pub fn cline_upstream_overrides() -> Vec<(String, String)> {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config
                .cline_upstream_headers
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
        }
    }
    Vec::new()
}

/// 更新数据保留设置（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`stats_api::put_retention`）**必须先校验范围**：本函数按「已合法」
/// 处理，越界值会被 `days_field` 的回读逻辑丢弃（那会让用户以为设置生效了）。
///
/// 内存快照与 raw 底稿一起改（与 `set_api_key` 同一模式）：前者让下一次裁剪
/// 立刻用新值，后者保证写盘时不会把字段吃掉。无论写盘成功与否内存都已更新
/// （与其它 setter 一致），所以「设置页保存 → 立即清理」不依赖磁盘 IO。
pub fn set_retention(patch: RetentionPatch) -> bool {
    update(|config| {
        let mut next = config.retention;
        // 未传的项保持原值，不把默认值固化到配置里。
        let mut apply = |key: &str, value: Option<i64>, slot: &mut i64| {
            if let Some(value) = value {
                config.raw.insert(key.to_string(), Value::from(value));
                *slot = value;
            }
        };
        apply(KEY_LOG_RETENTION_DAYS, patch.log_days, &mut next.log_days);
        apply(KEY_LOG_RETENTION_COUNT, patch.log_count, &mut next.log_count);
        apply(
            KEY_REQUEST_RETENTION_DAYS,
            patch.request_days,
            &mut next.request_days,
        );
        apply(
            KEY_REQUEST_RETENTION_COUNT,
            patch.request_count,
            &mut next.request_count,
        );
        apply(KEY_DAILY_RETENTION_DAYS, patch.daily_days, &mut next.daily_days);
        if let Some(enabled) = patch.request_log_enabled {
            config
                .raw
                .insert(KEY_REQUEST_LOG_ENABLED.to_string(), Value::Bool(enabled));
            next.request_log_enabled = enabled;
        }
        config.retention = next;
    })
}

/// 更新一条间隔型任务（`None` = 该项不动），返回是否写盘成功。
///
/// `key` 必须是本模块的 `KEY_CREDENTIAL_MAINTENANCE` 等四个常量之一 ——
/// 它们是 `scheduledTasks` 下的子键，**不在这里做白名单校验**：调用方
/// （`scheduled_tasks::configure`）已经按任务 id 查过注册表，认不出的 id
/// 在那一层就被拒了。
///
/// 调用方**必须先校验间隔范围**（与 `set_retention` 同一约定）：本函数按
/// 「已合法」处理，越界值会被 `interval_field` 的回读逻辑丢弃。
///
/// 与 `set_retention` 同一模式：内存快照与 raw 底稿一起改 —— 前者让正在跑的
/// 循环下一轮就用新间隔（不必重启进程），后者保证写盘时不吃掉兄弟字段
/// （只改一条任务时，`scheduledTasks` 下其余各条必须原样保留）。
pub fn set_scheduled_task(
    key: &str,
    patch: IntervalTaskPatch,
    min: i64,
    max: i64,
) -> bool {
    let key = key.to_string();
    update(move |config| {
        // 先在 raw 里把这条任务的子对象取出来（不存在就建一个），再逐项写入。
        // 用 `entry` 形态而不是「重建整个 scheduledTasks」：后者会抹掉其它三条
        // 任务的设置，以及将来可能加进去的兄弟字段。
        let root = config
            .raw
            .entry(KEY_SCHEDULED_TASKS.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !root.is_object() {
            // 文件里被手改成了非对象（如字符串）：整块替换成对象。
            // 不静默忽略 —— 那会让保存「成功」但值没落盘，比覆盖更糟。
            *root = Value::Object(Map::new());
        }
        let Some(tasks) = root.as_object_mut() else {
            return;
        };
        let entry = tasks
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let Some(task) = entry.as_object_mut() else {
            return;
        };
        if let Some(enabled) = patch.enabled {
            task.insert("enabled".to_string(), Value::Bool(enabled));
        }
        if let Some(interval) = patch.interval {
            // 写入前按范围收口：调用方已校验过，这里再夹一次只是防御
            //（手改文件与接口两条路径都不该把越界值落到盘上）
            task.insert(
                "interval".to_string(),
                Value::from(interval.clamp(min, max)),
            );
        }
        // 关键一步：重解析内存快照。**不能**只改 raw ——
        // 循环读的是 `scheduled_settings()` 里的解析结果，不同步刷新的后果是
        // 「界面上改完、循环还是按旧间隔跑」（且要等下次重启才生效），
        // 与保留期那套「改完立刻生效」的承诺不一致。
        config.scheduled = scheduled_from(&config.raw);
    })
}

/// 更新请求重试设置（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`retry_api::put_retry`）**必须先校验范围**：本函数按「已合法」
/// 处理，越界值会被 `bounded_int_field` 的回读逻辑丢弃（那会让用户以为
/// 设置生效了）。
///
/// 与 `set_retention` 同一模式：内存快照与 raw 底稿一起改 —— 前者让下一个
/// 失败请求立刻用新值，后者保证写盘时不吃掉 config.json 里的其它字段。
pub fn set_retry(patch: RetryPatch) -> bool {
    update(|config| {
        let mut next = config.retry.clone();
        if let Some(count) = patch.count {
            config.raw.insert(KEY_RETRY_COUNT.to_string(), Value::from(count));
            next.count = count;
        }
        if let Some(count) = patch.account_switch_count {
            config
                .raw
                .insert(KEY_RETRY_ACCOUNT_SWITCH_COUNT.to_string(), Value::from(count));
            next.account_switch_count = count;
        }
        if let Some(seconds) = patch.interval_seconds {
            config
                .raw
                .insert(KEY_RETRY_INTERVAL_SECONDS.to_string(), Value::from(seconds));
            next.interval_seconds = seconds;
        }
        if let Some(codes) = &patch.no_retry_codes {
            // raw 底稿存「与 API 契约同形」的整数数组（写侧已校验排序去重，
            // 这里原样落库）；内存快照换成新的共享切片
            let array: Vec<Value> = codes.iter().map(|code| Value::from(*code)).collect();
            config
                .raw
                .insert(KEY_RETRY_NO_RETRY_CODES.to_string(), Value::Array(array));
            next.no_retry_codes = std::sync::Arc::from(codes.as_slice());
        }
        config.retry = next;
        error_policy::sync_legacy(&mut config.raw, patch.no_retry_codes.is_some());
        config.error_policy = error_policy::from_raw(&config.raw);
    })
}

// ─── 上游请求超时（connectTimeoutSeconds / headersTimeoutSeconds /
//     streamIdleTimeoutSeconds / bodyTimeoutSeconds）──────────────────

/// 只取四项超时的轻量读取（**不克隆整份 raw**）。
///
/// 与 `retry_settings()` 同一取舍：转发层每次发送、每个分片都要取一次，
/// 读锁取一份 `Copy` 快照即可。未初始化时给默认值。
pub fn timeout_settings() -> TimeoutSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.timeouts;
        }
    }
    TimeoutSettings::default()
}

/// 更新四项超时（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`timeouts_api::put_timeouts`）**必须先校验范围**：本函数按
/// 「已合法」处理，越界值会被 `bounded_int_field` 的回读逻辑丢弃。
/// 与 `set_retry` 同一模式：内存快照与 raw 底稿一起改。
pub fn set_timeouts(patch: TimeoutPatch) -> bool {
    update(|config| {
        let mut next = config.timeouts;
        let mut write = |key: &str, value: i64, slot: &mut i64| {
            config.raw.insert(key.to_string(), Value::from(value));
            *slot = value;
        };
        if let Some(seconds) = patch.connect_seconds {
            write(KEY_TIMEOUT_CONNECT_SECONDS, seconds, &mut next.connect_seconds);
        }
        if let Some(seconds) = patch.headers_seconds {
            write(KEY_TIMEOUT_HEADERS_SECONDS, seconds, &mut next.headers_seconds);
        }
        if let Some(seconds) = patch.stream_idle_seconds {
            write(
                KEY_TIMEOUT_STREAM_IDLE_SECONDS,
                seconds,
                &mut next.stream_idle_seconds,
            );
        }
        if let Some(seconds) = patch.body_seconds {
            write(KEY_TIMEOUT_BODY_SECONDS, seconds, &mut next.body_seconds);
        }
        config.timeouts = next;
    })
}

/// 下游流式连接是否启用心跳保活（默认开）。
pub fn stream_keepalive_enabled() -> bool {
    with_raw(|raw| {
        raw.get(KEY_STREAM_KEEPALIVE_ENABLED)
            .and_then(Value::as_bool)
            .unwrap_or(true)
    })
    .unwrap_or(true)
}

/// 心跳间隔（秒，夹在合法范围内）。
pub fn stream_keepalive_seconds() -> i64 {
    with_raw(|raw| {
        raw.get(KEY_STREAM_KEEPALIVE_SECONDS)
            .and_then(Value::as_i64)
            .unwrap_or(DEFAULT_STREAM_KEEPALIVE_SECONDS)
            .clamp(MIN_STREAM_KEEPALIVE_SECONDS, MAX_STREAM_KEEPALIVE_SECONDS)
    })
    .unwrap_or(DEFAULT_STREAM_KEEPALIVE_SECONDS)
}

/// 启用时返回心跳间隔，未启用返回 None。
pub fn stream_keepalive_interval() -> Option<std::time::Duration> {
    stream_keepalive_enabled()
        .then(|| std::time::Duration::from_secs(stream_keepalive_seconds() as u64))
}

/// 一次原子写入心跳保活的开关与/或间隔；`None` 表示该项不动。返回是否写盘成功。
pub fn set_stream_keepalive(enabled: Option<bool>, seconds: Option<i64>) -> bool {
    let clamped = seconds.map(|value| value.clamp(MIN_STREAM_KEEPALIVE_SECONDS, MAX_STREAM_KEEPALIVE_SECONDS));
    update_raw_fields(move |raw| {
        if let Some(enabled) = enabled {
            raw.insert(KEY_STREAM_KEEPALIVE_ENABLED.to_string(), Value::Bool(enabled));
        }
        if let Some(seconds) = clamped {
            raw.insert(KEY_STREAM_KEEPALIVE_SECONDS.to_string(), Value::from(seconds));
        }
    })
}

pub fn set_stream_keepalive_enabled(enabled: bool) -> bool {
    set_stream_keepalive(Some(enabled), None)
}

pub fn set_stream_keepalive_seconds(seconds: i64) -> bool {
    set_stream_keepalive(None, Some(seconds))
}

// ─── 排队等待（queueMaxWaits / queueWaitSeconds）──────────────

/// 只取排队等待的两项（**不克隆整份 raw**）。
///
/// 与 `timeout_settings()` 同一取舍：走排队制的适配器每次遇到排队都要取一次，
/// 读锁取一份 `Copy` 快照即可。未初始化时给默认值。
pub fn queue_settings() -> QueueSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.queue;
        }
    }
    QueueSettings::default()
}

/// 更新排队等待（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`queue_api::put_queue`）**必须先校验范围**：本函数按「已合法」处理，
/// 越界值会被 `bounded_int_field` 的回读逻辑丢弃。与 `set_timeouts` 同一模式：
/// 内存快照与 raw 底稿一起改。
pub fn set_queue(patch: QueuePatch) -> bool {
    update(|config| {
        let mut next = config.queue;
        if let Some(count) = patch.max_waits {
            config
                .raw
                .insert(KEY_QUEUE_MAX_WAITS.to_string(), Value::from(count));
            next.max_waits = count;
        }
        if let Some(seconds) = patch.wait_seconds {
            config
                .raw
                .insert(KEY_QUEUE_WAIT_SECONDS.to_string(), Value::from(seconds));
            next.wait_seconds = seconds;
        }
        if let Some(seconds) = patch.account_wait_seconds {
            config.raw.insert(
                KEY_ACCOUNT_QUEUE_WAIT_SECONDS.to_string(),
                Value::from(seconds),
            );
            next.account_wait_seconds = seconds;
        }
        if let Some(max_requests) = patch.account_max_requests {
            config.raw.insert(
                KEY_ACCOUNT_QUEUE_MAX_REQUESTS.to_string(),
                Value::from(max_requests),
            );
            next.account_max_requests = max_requests;
        }
        config.queue = next;
    })
}

// ─── ZCode 验证码令牌池（zcodeCaptchaPoolTarget / PollMs / MaxPerRound）──

/// 只取令牌池的三项（**不克隆整份 raw**）。
///
/// 与 `queue_settings()` 同一取舍：stats 端点每次被铸造器轮询都要取一次，
/// 读锁取一份 `Copy` 快照即可。未初始化时给默认值。
pub fn captcha_pool_settings() -> CaptchaPoolSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.captcha_pool;
        }
    }
    CaptchaPoolSettings::default()
}

/// 更新令牌池节奏（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`zcode_captcha_pool_api::put_captcha_pool`）**必须先校验范围**：
/// 本函数按「已合法」处理，越界值会被 `bounded_int_field` 的回读逻辑丢弃。
/// 与 `set_queue` 同一模式：内存快照与 raw 底稿一起改。
pub fn set_captcha_pool(patch: CaptchaPoolPatch) -> bool {
    update(|config| {
        let mut next = config.captcha_pool;
        if let Some(target) = patch.target {
            config
                .raw
                .insert(KEY_CAPTCHA_POOL_TARGET.to_string(), Value::from(target));
            next.target = target;
        }
        if let Some(poll_ms) = patch.poll_ms {
            config
                .raw
                .insert(KEY_CAPTCHA_POOL_POLL_MS.to_string(), Value::from(poll_ms));
            next.poll_ms = poll_ms;
        }
        if let Some(max_per_round) = patch.max_per_round {
            config.raw.insert(
                KEY_CAPTCHA_POOL_MAX_PER_ROUND.to_string(),
                Value::from(max_per_round),
            );
            next.max_per_round = max_per_round;
        }
        config.captcha_pool = next;
    })
}

// ─── 会话图片压缩（imageCompressEnabled / MaxEdge / Quality / ThresholdKb）──

/// 只取图片压缩设置（**不克隆整份 raw**）。
///
/// 与 `timeout_settings()` 同一取舍：转发层每次发送前都要取一次，读锁取一份
/// `Copy` 快照即可。未初始化时给默认值（**关**）。
pub fn image_compress_settings() -> ImageCompressSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.image_compress;
        }
    }
    ImageCompressSettings::default()
}

/// 更新会话图片压缩设置（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`api::image_compress::put_image_compress`）**必须先校验范围**：本函数
/// 按「已合法」处理，越界值会被 `bounded_int_field` 的回读逻辑丢弃。与
/// `set_captcha_pool` 同一模式：内存快照与 raw 底稿一起改。
pub fn set_image_compress(patch: ImageCompressPatch) -> bool {
    update(|config| {
        let mut next = config.image_compress;
        if let Some(enabled) = patch.enabled {
            config
                .raw
                .insert(KEY_IMAGE_COMPRESS_ENABLED.to_string(), Value::Bool(enabled));
            next.enabled = enabled;
        }
        let mut write_int = |key: &str, value: i64, slot: &mut i64| {
            config.raw.insert(key.to_string(), Value::from(value));
            *slot = value;
        };
        if let Some(max_edge) = patch.max_edge {
            write_int(KEY_IMAGE_COMPRESS_MAX_EDGE, max_edge, &mut next.max_edge);
        }
        if let Some(quality) = patch.quality {
            write_int(KEY_IMAGE_COMPRESS_QUALITY, quality, &mut next.quality);
        }
        if let Some(threshold_kb) = patch.threshold_kb {
            write_int(
                KEY_IMAGE_COMPRESS_THRESHOLD_KB,
                threshold_kb,
                &mut next.threshold_kb,
            );
        }
        config.image_compress = next;
    })
}

// ─── 账号路由（routingStrategy / routingSticky / 退避 / 垫底 / 熔断）──

/// 只取路由设置的轻量读取（**不克隆整份 raw**）。
///
/// 与 `timeout_settings()` 同一取舍：转发层每次选路都要取一次，读锁取一份
/// `Copy` 快照即可。未初始化时给默认值。
pub fn routing_settings() -> RoutingSettings {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.routing;
        }
    }
    RoutingSettings::default()
}

/// 更新路由设置（`None` = 该项不动），返回是否写盘成功。
///
/// 调用方（`routing_api::put_routing`）**必须先校验范围**：本函数按「已合法」
/// 处理，越界值会被 `bounded_int_field` 的回读逻辑丢弃。与 `set_timeouts`
/// 同一模式：内存快照与 raw 底稿一起改。
pub fn set_routing(patch: RoutingPatch) -> bool {
    update(|config| {
        let mut next = config.routing;
        if let Some(strategy) = patch.strategy {
            config
                .raw
                .insert(KEY_ROUTING_STRATEGY.to_string(), Value::from(strategy.as_str()));
            next.strategy = strategy;
        }
        if let Some(sticky) = patch.sticky {
            config
                .raw
                .insert(KEY_ROUTING_STICKY.to_string(), Value::from(sticky.as_str()));
            next.sticky = sticky;
        }
        if let Some(priority) = patch.priority {
            config
                .raw
                .insert(KEY_ROUTING_PRIORITY.to_string(), Value::from(priority.as_str()));
            next.priority = priority;
        }
        if let Some(busy_policy) = patch.busy_policy {
            config
                .raw
                .insert(KEY_ROUTING_BUSY_POLICY.to_string(), Value::from(busy_policy.as_str()));
            next.busy_policy = busy_policy;
        }
        let mut write_bool = |key: &str, value: bool, slot: &mut bool| {
            config.raw.insert(key.to_string(), Value::Bool(value));
            *slot = value;
        };
        if let Some(enabled) = patch.failover_backoff {
            write_bool(KEY_ROUTING_FAILOVER_BACKOFF, enabled, &mut next.failover_backoff);
        }
        if let Some(enabled) = patch.sink {
            write_bool(KEY_ROUTING_SINK, enabled, &mut next.sink);
        }
        if let Some(enabled) = patch.breaker_enabled {
            write_bool(KEY_ROUTING_BREAKER_ENABLED, enabled, &mut next.breaker_enabled);
        }
        if let Some(enabled) = patch.provider_prefixed_models {
            write_bool(
                KEY_ROUTING_PROVIDER_PREFIXED_MODELS,
                enabled,
                &mut next.provider_prefixed_models,
            );
        }
        if let Some(count) = patch.breaker_threshold {
            config
                .raw
                .insert(KEY_ROUTING_BREAKER_THRESHOLD.to_string(), Value::from(count));
            next.breaker_threshold = count;
        }
        if let Some(seconds) = patch.breaker_timeout_seconds {
            config
                .raw
                .insert(KEY_ROUTING_BREAKER_TIMEOUT.to_string(), Value::from(seconds));
            next.breaker_timeout_seconds = seconds;
        }
        if let Some(count) = patch.breaker_success_threshold {
            config
                .raw
                .insert(KEY_ROUTING_BREAKER_SUCCESS.to_string(), Value::from(count));
            next.breaker_success_threshold = count;
        }
        config.routing = next;
        error_policy::sync_legacy(&mut config.raw, false);
        config.error_policy = error_policy::from_raw(&config.raw);
    })
}
