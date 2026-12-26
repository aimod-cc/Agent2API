//! 定时签到 —— 按条目区间为每个账号生成每日随机计划。
//!
//! 主签到、补签与手动签到共用 `core::billing::checkin`，这里只决定执行时机与范围。
//! 排程按北京时间计算并持久化；轮询从墙上时钟重新判断，重启或休眠后补跑已到时、
//! 尚未执行的账号，不提前执行未来安排。执行前落账号尝试标记，避免中途退出后重复主轮。
//! 各提供商的专属窗口、补签点与活动重试分别计算，配置与 CRUD 在 `core::checkin_schedules`。

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, FixedOffset, TimeZone};
use serde_json::{json, Map, Value};

use crate::server::config;
use crate::server::core::account_store::AccountStore;
use crate::server::core::beijing;
use crate::server::core::billing::checkin;
use crate::server::core::billing::BillingService;
use crate::server::core::checkin_schedules::{self, Schedule};
use crate::server::logging;

mod execution;
mod retry;
mod scheduler;
mod state;
pub mod times;

/// 轮询间隔：30 秒足够精确到分钟，又不会让计时器显得忙（Node 版 TICK_MS）
pub const TICK_MS: u64 = 30_000;

/// 默认触发时刻：零点一分（Node 版 DEFAULT_TIME）
pub const DEFAULT_TIME: &str = "00:01";

/// 缺省触发时刻（`DEFAULT_TIME` 的 owned 形态，读侧兜底用）
pub fn default_time() -> String {
    DEFAULT_TIME.to_string()
}

/// 某个已安装插件当前是否实际声明支持每日签到：
/// 优先看 `CheckinInfo.daily`（显式声明了 `daily: false` 的如活动福利/按需任务不进每日签到），
/// 未声明 `CheckinInfo` 的旧插件回落到 `capabilities.checkin`。
pub(crate) fn plugin_supports_daily_checkin(id: &str) -> bool {
    if let Some(declared) = crate::server::core::plugin_host::checkin_of(id) {
        return declared.daily;
    }
    crate::server::core::providers::adapter::adapter_by_id(id)
        .and_then(|adapter| adapter.plugin_checkin_capability())
        == Some(true)
}

/// 当前**已知**的每日签到提供商清单：全部已装入且申报支持每日签到的插件 +
/// 历史记录中保留的插件项（`pluginProvidersSeen`）。
///
/// 不再维护编译期写死名单：谁能签到完全由插件握手申报决定。
/// 排序优先沿用既有注册表展示顺序，其余新插件按原排序排在末尾。
///
/// ── 这是「**已知**清单」，不是「**可用**清单」（别拿它直接渲染）──
/// 它同时是配置校验的白名单与保存接口的过滤器，保留卸载/暂未加载插件的历史项；
/// 界面渲染（签到中心分组、范围复选框）一律用 [`available_checkin_providers`]。
pub(crate) fn online_daily_checkin_providers() -> Vec<String> {
    let mut list: Vec<String> = crate::server::core::plugin_host::installed_ids()
        .into_iter()
        .filter(|id| plugin_supports_daily_checkin(id))
        .collect();
    list.sort_by_key(|id| {
        let idx = crate::server::core::providers::provider_index(id);
        (idx.is_none(), idx.unwrap_or(usize::MAX))
    });
    list
}

/// 缺省的签到提供商集合（当前已知的全部每日签到插件）。
/// 界面渲染用 [`available_checkin_providers`]。
pub fn default_providers() -> Vec<String> {
    checkin_providers()
}

pub fn checkin_providers() -> Vec<String> {
    let mut list = online_daily_checkin_providers();
    let seen = config::with_raw(|raw| {
        raw.get(CONFIG_KEY)
            .and_then(|value| value.get("pluginProvidersSeen"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default();
    for id in seen {
        if list.iter().any(|known| known == &id) {
            continue;
        }
        // 已运行且明确关闭每日签到的插件不再沿用历史缓存（避免下架后仍留空条目），
        // 仅在插件未加载/停用或正在热更新切换时保留范围设置。
        if crate::server::core::plugin_host::serves_provider(&id)
            && !crate::server::core::plugin_host::is_switching(&id)
            && !plugin_supports_daily_checkin(&id)
        {
            continue;
        }
        list.push(id);
    }
    list
}

/// 界面上**该显示**的签到提供商清单（签到中心分组、范围复选框、筛选项）。
///
/// ── 与 [`checkin_providers`] 的分工（改之前先读这段）────────────
/// `checkin_providers` = 「已知有哪些家能签到」——配置校验的白名单，必须完整。
/// 本函数 = 「此刻哪些家真的能签」——只给界面用。没装插件时这里就是空的，
/// 那正是真实状态：本版本的签到执行体全在插件里（连 WorkBuddy 的
/// `billing.checkin-claim` 都要经 `billing.admin` 转给插件），网关里一个都没有。
///
/// ── 判据只有「插件接管了吗」（2026-10 用户决定）────────────────
/// **不**看「库里有没有它的账号」。用户明确：插件不在，这家就该不存在；
/// 已有账号的数据留在库里，装上插件后原样回来。带上「有账号也显示」会让
/// 没装插件的用户看到一屏点了必然失败的行。
///
/// ⚠️ 别在这里按「哪一类提供商」写死判断（比如「反代才有签到」）：那是把
/// 今天的事实当永久约定，将来给自定义家接签到链路时会静默失效。
pub fn available_checkin_providers(_store: &AccountStore) -> Vec<String> {
    checkin_providers()
        .into_iter()
        .filter(|id| {
            crate::server::core::plugin_host::serves_provider(id)
                && plugin_supports_daily_checkin(id)
        })
        .collect()
}

/// 当前实际可用的限时活动提供商（插件已加载且申报了 `has_campaign_rewards`）。
pub fn available_campaign_providers() -> Vec<String> {
    crate::server::core::plugin_host::installed_ids()
        .into_iter()
        .filter(|id| {
            crate::server::core::plugin_host::serves_provider(id)
                && crate::server::core::plugin_host::has_campaign_rewards(id)
        })
        .collect()
}

/// 定时签到计划界面上可选的全部目标：先每日签到，再限时活动（`campaign:<id>`）。
pub fn available_schedule_targets(store: &AccountStore) -> Vec<String> {
    let mut list = available_checkin_providers(store);
    for id in available_campaign_providers() {
        list.push(checkin_schedules::target::campaign_key(&id));
    }
    list
}

/// 定时签到计划的配置校验白名单：每日签到已知清单 + 限时活动（含已保存但插件暂未加载的项）。
pub fn known_schedule_targets() -> Vec<String> {
    let mut list = checkin_providers();
    for id in available_campaign_providers() {
        let key = checkin_schedules::target::campaign_key(&id);
        if !list.iter().any(|known| known == &key) {
            list.push(key);
        }
    }
    let seen = config::with_raw(|raw| {
        raw.get(CONFIG_KEY)
            .and_then(|value| value.get("campaignTargetsSeen"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default();
    for id in seen {
        let provider = checkin_schedules::target::provider_id(&id);
        if provider.is_empty() {
            continue;
        }
        if crate::server::core::plugin_host::serves_provider(provider)
            && !crate::server::core::plugin_host::is_switching(provider)
            && !crate::server::core::plugin_host::has_campaign_rewards(provider)
        {
            continue;
        }
        let key = checkin_schedules::target::campaign_key(provider);
        if !list.iter().any(|known| known == &key) {
            list.push(key);
        }
    }
    list
}
/// 提供商的展示名（从注册表查，查不到就原样回显 id）。
///
/// 这是**签到语境**的展示名（签到中心的分组、自动签到的提供商勾选共用这一份）。
pub fn provider_label(id: &str) -> String {
    crate::server::core::providers::label_of(id)
}

/// 归一化配置里的提供商清单：只认已知清单里的 id（去重、保持顺序），
/// 缺失 / 空数组 / 全是非法值都回落到已知清单。
///
/// 存量兼容：仅当已知清单里已存在 `qoder-intl` 且勾选了 `qoder` 但未含
/// `qoder-intl` 时，才紧跟其后补齐，避免拆家前配置静默漏掉国际版；不会凭空注入
/// 未安装或不在白名单里的 ID。
pub(crate) fn normalize_providers_with(value: Option<&Value>, known: &[String]) -> Vec<String> {
    let mut picked = value
        .and_then(Value::as_array)
        .map(|list| {
            known
                .iter()
                .filter(|id| list.iter().any(|item| item.as_str() == Some(id.as_str())))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if picked.is_empty() {
        picked = known.to_vec();
    }
    if known.iter().any(|id| id == "qoder-intl") {
        if let Some(pos) = picked.iter().position(|id| id == "qoder") {
            if !picked.contains(&"qoder-intl".to_string()) {
                picked.insert(pos + 1, "qoder-intl".to_string());
            }
        }
    }
    picked
}

fn valid_plugin_provider_id(provider: &str) -> bool {
    !provider.is_empty()
        && provider.len() <= 128
        && provider
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
        && !provider.starts_with(crate::server::core::custom_providers::ID_PREFIX)
        && !crate::server::core::providers::availability::is_suspended(provider)
}

/// 插件未加载时仍需在读写/保存中保留的目标：
/// 合法的插件提供商 ID（排除 `custom-*`、停用身份与内置纯订阅）在插件暂未上线时
/// 一律保留，避免热更新或未加载期间丢失用户的定时计划配置。
pub(crate) fn is_preserved_unloaded_target(target_id: &str) -> bool {
    let (_kind, provider) = checkin_schedules::target::parse(target_id);
    valid_plugin_provider_id(provider)
        && !crate::server::core::plugin_host::serves_provider(provider)
        && !crate::server::core::providers::subscriptions::contains(provider)
}

/// 合并在线白名单与「暂未加载但仍应保留」的目标（来自旧条目或本次提交列表）。
pub(crate) fn known_schedule_targets_with_preserved(
    existing: Option<&[String]>,
    submitted: Option<&[Value]>,
) -> Vec<String> {
    let mut known = known_schedule_targets();
    let mut push_preserved = |candidate: &str| {
        if !known.iter().any(|existing_id| existing_id == candidate)
            && is_preserved_unloaded_target(candidate)
        {
            known.push(candidate.to_string());
        }
    };
    if let Some(items) = existing {
        for item in items {
            push_preserved(item);
        }
    }
    if let Some(items) = submitted {
        for item in items.iter().filter_map(Value::as_str) {
            push_preserved(item);
        }
    }
    known
}

pub(crate) fn normalize_schedule_targets_with(
    value: Option<&Value>,
    known: &[String],
    default_daily: &[String],
) -> Vec<String> {
    let mut picked = value
        .and_then(Value::as_array)
        .map(|list| {
            let mut result: Vec<String> = known
                .iter()
                .filter(|id| list.iter().any(|item| item.as_str() == Some(id.as_str())))
                .cloned()
                .collect();
            for item in list.iter().filter_map(Value::as_str) {
                if !result.iter().any(|existing| existing == item)
                    && is_preserved_unloaded_target(item)
                {
                    result.push(item.to_string());
                }
            }
            result
        })
        .unwrap_or_default();
    if picked.is_empty() {
        picked = default_daily.to_vec();
    }
    if known.iter().any(|id| id == "qoder-intl") {
        if let Some(pos) = picked.iter().position(|id| id == "qoder") {
            if !picked.contains(&"qoder-intl".to_string()) {
                picked.insert(pos + 1, "qoder-intl".to_string());
            }
        }
    }
    picked
}

pub fn normalize_providers(value: Option<&Value>) -> Vec<String> {
    // 用 `checkin_providers()`（含插件家）而不是常量表：插件的签到能力位在
    // 运行期才知道，拿常量表过滤会把用户勾选的插件家静默丢掉。
    let known = checkin_providers();
    normalize_providers_with(value, &known)
}

/// config.json 里承载定时签到状态的键。
/// `pub(crate)`：多条目配置（`core::checkin_schedules`）在同一个键下读写。
pub(crate) const CONFIG_KEY: &str = "autoCheckin";

/// 配置类错误（对应 Node 版 AutoCheckinConfigError）。
///
/// **注意 statusCode 是 400 而不是 409**：Node 版 `AutoCheckinConfigError`
/// 构造里写死 `statusCode = 400`，于是 server.mjs 的 `throw new
/// AutoCheckinConfigError('签到正在执行中，请稍候')`（run 路由）经 errorPayload
/// 得到的是 **400 + OpenAI 风格 body**，而不是 409。实测（2026-09-17）用非法
/// time 打 POST /api/auto-checkin 拿到的正是
/// `400 {"error":{"message":"时间超出范围（00:00 - 23:59）","type":"invalid_request_error"}}`。
/// 契约以 Node 版为准，这里保持一致（`CHECKIN_BUSY_STATUS` 单独抽出，
/// 万一确认要用 409，改一处即可）。
#[derive(Clone, Debug)]
pub struct AutoCheckinConfigError {
    pub message: String,
    pub status_code: i32,
}

/// run 路由「正在执行中」的状态码：与 Node 的 AutoCheckinConfigError 一致为 400
pub const CHECKIN_BUSY_STATUS: i32 = 400;

/// 「正在执行中」的文案：`/api/auto-checkin/run`、条目的「立即执行」与手动批量签到三处同一句
pub const CHECKIN_BUSY_MESSAGE: &str = "签到正在执行中，请稍候";

impl AutoCheckinConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: 400,
        }
    }
}

impl std::fmt::Display for AutoCheckinConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

// ─── 时间工具（对照 Node 的同名函数）────────────────────────

/// JS `String(value)` 的近似：只用于 normalizeTime 的输入转换。
/// `value ?? ''` 在 Node 里把 null/undefined 变成空串，其余走 String()：
/// 数字/布尔取字面量，对象/数组在 JS 里是 "[object Object]" / 逗号拼接 ——
/// 这些形态只可能来自手改的请求体或 config.json，最终都会被正则拒掉。
fn js_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Object(_)) => "[object Object]".to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// 校验并归一化 HH:MM，返回补零后的文本（对应 Node 版 normalizeTime）。
///
/// 正则 `^(\d{1,2}):(\d{1,2})$` 手写等价实现：冒号两侧各 1-2 位 ASCII 数字，
/// 且**整串**必须如此（`\d` 在 JS 里不含全角数字、不允许前后空白 ——
/// 前后空白在 Node 里由 `String(value).trim()` 提前去掉）。
pub fn normalize_time(value: Option<&Value>) -> Result<String, AutoCheckinConfigError> {
    let text = js_text(value);
    let text = text.trim();
    let parsed = text
        .split_once(':')
        .filter(|(head, tail)| {
            let digits = |part: &str| {
                !part.is_empty()
                    && part.len() <= 2
                    && part.bytes().all(|byte| byte.is_ascii_digit())
            };
            digits(head) && digits(tail) && !tail.contains(':')
        })
        .and_then(|(head, tail)| Some((head.parse::<u32>().ok()?, tail.parse::<u32>().ok()?)));
    let Some((hour, minute)) = parsed else {
        return Err(AutoCheckinConfigError::new(
            "时间格式应为 HH:MM（例如 00:01）",
        ));
    };
    if hour > 23 || minute > 59 {
        return Err(AutoCheckinConfigError::new("时间超出范围（00:00 - 23:59）"));
    }
    Ok(format!("{hour:02}:{minute:02}"))
}

/// 北京日期键 YYYY-MM-DD：用于「今天是否已触发」的判定。
///
/// 为什么不能用 UTC 算：UTC+8 的凌晨 00:01 在 UTC 下还是前一天，会让
/// 「今天签过没有」的判重错一整天（移植来源 Node 版用本地时区，作者在
/// 国内恰好等于 UTC+8 —— 这里显式钉住北京时间，见 `core::beijing`）。
pub fn date_key(now: DateTime<FixedOffset>) -> String {
    beijing::date_key(now)
}

/// 北京时间的今天（`YYYY-MM-DD`）——「今天是否已触发」判定的统一入口。
pub fn today_key() -> String {
    beijing::today_key()
}

/// 今天的 HH:MM 时刻（北京时间）；time 文本非法时 None。
///
/// Node 用 `target.setHours(hour, minute, 0, 0)`（就地改到当天）；
/// chrono 没有 set_* 的就地 API，用 `with_ymd_and_hms` 重建。
/// 固定偏移没有夏令时问题（构造恒为 `Single`），因此不需要 Node 那种
/// 「DST 当天该时刻不存在」的兜底 —— `single()` 取不到就当 None，
/// 也就是这台机器上的时钟环境异常到连北京时间的固定偏移都构造不出来。
fn today_at(time_text: &str, now: DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>> {
    normalize_today_at(time_text, now)
}

/// [`today_at`] 的实现本体（`times` 子模块要用同一套构造，见那里的说明）
pub(crate) fn normalize_today_at(
    time_text: &str,
    now: DateTime<FixedOffset>,
) -> Option<DateTime<FixedOffset>> {
    let normalized = normalize_time(Some(&Value::String(time_text.to_string()))).ok()?;
    let (hour, minute) = normalized.split_once(':')?;
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    let naive = now.date_naive().and_hms_opt(hour, minute, 0)?;
    beijing::offset().from_local_datetime(&naive).single()
}

// ─── 状态读写 ───────────────────────────────────────────────

/// `autoCheckin` 字段的原始对象（非对象/缺失都给空对象）。
/// `pub(crate)`：多条目配置（`core::checkin_schedules`）在同一个键下读写，
/// 合并写回的逻辑只有这一份。
pub(crate) fn raw_object() -> Map<String, Value> {
    config::with_raw(|raw| match raw.get(CONFIG_KEY) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    })
    .unwrap_or_default()
}

/// 总开关（`autoCheckin.enabled`）：关了所有条目都不跑。
/// 条目自己的开关在 `checkin_schedules::Schedule::enabled`，两层都开着才跑。
pub fn master_enabled() -> bool {
    config::with_raw(|raw| {
        raw.get(CONFIG_KEY)
            .and_then(|value| value.get("enabled"))
            .and_then(Value::as_bool)
            == Some(true)
    })
    .unwrap_or(false)
}

/// 合并写回 `autoCheckin`（对应 Node 版 writeState 的 `{...current, ...patch}`）。
/// 走 config.rs 的 `update_raw_field`，config.json 里的其它字段原样保留。
/// `pub(crate)`：多条目配置在同一键下写回，合并逻辑只有这一份。
pub(crate) fn write_state(patch: Value) {
    update_state(|state| {
        if let Value::Object(patch) = patch {
            state.extend(patch);
        }
    });
}

pub(crate) fn update_state(apply: impl FnOnce(&mut Map<String, Value>)) {
    config::update_raw_field_with(CONFIG_KEY, |value| {
        let mut state = value.as_object().cloned().unwrap_or_default();
        apply(&mut state);
        *value = Value::Object(state);
    });
}

// ─── 服务句柄 ───────────────────────────────────────────────

/// 句柄内部状态：下载/签到这类长任务只在这里留「是否在跑」与调度任务句柄。
struct Inner {
    /// 是否已有一次签到在执行（对应 Node 的闭包变量 running）
    running: bool,
    /// 调度循环任务句柄（对应 Node 的 timer）
    task: Option<tokio::task::JoinHandle<()>>,
    /// 停机标志：stop() 置位后循环退出（幂等；再次 start 会重置）
    stopped: Arc<AtomicBool>,
    /// 正在跑的手动批量那一轮的叫停标志；没有手动批量在跑时是 `None`
    manual_cancel: Option<checkin::CancelFlag>,
    /// 最近一轮后台手动批量的状态（跑完后留着汇总，直到下一轮开始）
    manual_job: Option<Arc<ManualJobState>>,
}

/// 定时签到服务句柄：内部一把锁 + Clone，与 update / models 同构。
///
/// 锁只用来读写 running 与任务句柄这类微秒级操作；签到执行全程在锁外
/// （硬约束：持锁不做网络请求、不 await）。`running` 用 CAS 抢锁的方式表达
/// 「同时只跑一次」，与 Node 单线程下 `if (running) return` 的语义一致。
#[derive(Clone)]
pub struct AutoCheckin {
    store: AccountStore,
    billing: BillingService,
    inner: Arc<Mutex<Inner>>,
}

/// 抢到「执行中」标记的守卫：无论正常返回还是中途被取消（任务 abort、
/// 请求被断开），Drop 时都会把 running 复位 —— 对应 Node 的
/// `finally { running = false }`，同时避免 abort 把 running 永久卡在 true。
pub(crate) struct RunningGuard {
    inner: Arc<Mutex<Inner>>,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        match self.inner.lock() {
            Ok(mut guard) => guard.running = false,
            Err(poisoned) => poisoned.into_inner().running = false,
        }
    }
}

/// 手动批量那一轮的凭据：占着「执行中」标记，并带着这一轮的叫停标志。
///
/// 活到执行体结束为止 —— 跑完、出错、或者请求被取消执行体半路被丢，都算。
pub(crate) struct ManualBatch {
    claim: RunningGuard,
    cancel: checkin::CancelFlag,
}

impl ManualBatch {
    /// 交给执行体的控制项：带时间预算，可被叫停。
    pub(crate) fn control(&self) -> checkin::BatchControl {
        checkin::BatchControl::within(checkin::MANUAL_BATCH_BUDGET).cancellable(self.cancel.clone())
    }

    /// 这一轮的叫停标志：自己拼控制项的调用方用（后台一轮不设 45 秒预算，另报进度）。
    pub(crate) fn cancel_flag(&self) -> checkin::CancelFlag {
        self.cancel.clone()
    }
}

/// 后台一轮的总时长上限：后台任务不受管理请求超时约束，但也不能让一轮卡死的签到
/// 永远占着「执行中」标记。
const MANUAL_JOB_TIME_CAP: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// 后台一轮的状态：进度与跑完后的汇总。留在句柄上直到下一轮开始 —— 界面晚一步来取也取得到。
pub(crate) struct ManualJobState {
    progress: Arc<checkin::Progress>,
    started_at: i64,
    /// 跑完后的汇总（与同步接口的应答同形）；还在跑时是 `None`
    result: Mutex<Option<Value>>,
}

impl ManualJobState {
    fn status(&self) -> Value {
        let result = self.result.lock().unwrap_or_else(|error| error.into_inner()).clone();
        let (total, done, failed) = self.progress.snapshot();
        json!({
            "running": result.is_none(),
            "startedAt": self.started_at,
            "done": done,
            "total": total,
            "failed": failed,
            "result": result,
        })
    }
}

impl Drop for ManualBatch {
    /// 先注销叫停标志，再放开「执行中」标记（字段在 Drop 之后按声明顺序释放）——
    /// 注销之后叫停接口如实回「没有可叫停的」。
    fn drop(&mut self) {
        let mut inner = match self.claim.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if inner
            .manual_cancel
            .as_ref()
            .is_some_and(|flag| flag.is_same(&self.cancel))
        {
            inner.manual_cancel = None;
        }
    }
}

/// 后台任务的收尾保险：执行体万一 panic，也留下一句「异常结束」，
/// 免得界面对着一个永远「在跑」的状态轮询。
struct FinishJob(Arc<ManualJobState>);

impl Drop for FinishJob {
    fn drop(&mut self) {
        let mut result = self.0.result.lock().unwrap_or_else(|error| error.into_inner());
        if result.is_none() {
            *result = Some(json!({ "error": "签到任务异常结束" }));
        }
    }
}

impl AutoCheckin {
    pub fn new(store: AccountStore, billing: BillingService) -> Self {
        Self {
            store,
            billing,
            inner: Arc::new(Mutex::new(Inner {
                running: false,
                task: None,
                stopped: Arc::new(AtomicBool::new(false)),
                manual_cancel: None,
                manual_job: None,
            })),
        }
    }

    /// 起一轮后台手动批量：立刻返回这一轮的状态，执行体在后台任务里跑。
    ///
    /// `run` 收到这一轮的控制项（可叫停、报进度、不设 45 秒预算）、交出执行体；
    /// 放进箱子是因为它要进后台任务。已经有一轮在跑回 `Err`。
    pub(crate) fn start_manual_job<F>(&self, run: F) -> Result<Value, &'static str>
    where
        F: FnOnce(
                checkin::BatchControl,
            ) -> Pin<Box<dyn Future<Output = Result<Value, checkin::CheckinError>> + Send>>
            + Send
            + 'static,
    {
        let Some(batch) = self.try_start_manual_batch() else {
            return Err(CHECKIN_BUSY_MESSAGE);
        };
        let progress = Arc::new(checkin::Progress::default());
        let control = checkin::BatchControl::within(MANUAL_JOB_TIME_CAP)
            .cancellable(batch.cancel_flag())
            .reporting(progress.clone());
        let state = Arc::new(ManualJobState {
            progress,
            started_at: logging::now_ms(),
            result: Mutex::new(None),
        });
        self.lock().manual_job = Some(state.clone());
        let status = state.status();
        let task = run(control);
        crate::spawn_task(async move {
            let finish = FinishJob(state.clone());
            let summary = match task.await {
                Ok(summary) => summary,
                Err(error) => json!({ "error": error.message, "status": error.status_code }),
            };
            // 先放开「执行中」标记、注销叫停标志，再落结果：状态说「没在跑」的时候，
            // 下一轮一定起得来
            drop(batch);
            *state.result.lock().unwrap_or_else(|error| error.into_inner()) = Some(summary);
            drop(finish);
        });
        Ok(status)
    }

    /// 后台一轮的状态；没起过时是「没在跑、也没有结果」。
    pub fn manual_job_status(&self) -> Value {
        self.lock()
            .manual_job
            .as_deref()
            .map(ManualJobState::status)
            .unwrap_or_else(|| {
                json!({
                    "running": false, "startedAt": 0, "done": 0, "total": 0, "failed": 0,
                    "result": Value::Null,
                })
            })
    }

    /// 取锁；锁中毒（持锁 panic）不致命，接管内部数据继续用
    /// （与账号存储、脱敏器同一策略）
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 是否正在执行签到（getState().running）
    fn is_running(&self) -> bool {
        self.lock().running
    }

    /// 抢「执行中」标记：抢到返回守卫（Drop 时复位），已经有签到在跑返回 `None`。
    ///
    /// 定时那一侧（`fire_scoped` / `fire_planned`）与面板上的手动批量签到
    /// （`api::accounts`）共用这一把：谁先抢到谁跑，另一边按「上一次仍在执行」
    /// 跳过本轮。
    pub(crate) fn try_claim(&self) -> Option<RunningGuard> {
        let mut inner = self.lock();
        if inner.running {
            return None;
        }
        inner.running = true;
        Some(RunningGuard {
            inner: self.inner.clone(),
        })
    }

    /// 开一轮手动批量：抢「执行中」标记，并把这一轮的叫停标志登记到句柄上
    /// （`cancel_manual_batch` 找得到它）。已经有一轮在跑返回 `None`。
    pub(crate) fn try_start_manual_batch(&self) -> Option<ManualBatch> {
        let claim = self.try_claim()?;
        let cancel = checkin::CancelFlag::new();
        self.lock().manual_cancel = Some(cancel.clone());
        Some(ManualBatch { claim, cancel })
    }

    /// 叫停正在跑的手动批量。没有手动批量在跑时什么都不做，返回 `false` ——
    /// 定时签到那一轮不归这里管（它跑到自己的计划为止）。
    pub fn cancel_manual_batch(&self) -> bool {
        match self.lock().manual_cancel.clone() {
            Some(cancel) => {
                cancel.cancel();
                true
            }
            None => false,
        }
    }

    // ─── 设置 ───────────────────────────────────────────────

    /// 保存设置（对应 Node 版 configure 的兼容入口）。
    ///
    /// 多条目之后字段落点分两层：
    ///   - `enabled` → **总开关**（`autoCheckin.enabled`，语义不变）；
    ///   - `time` / `providers` → 落到**默认条目**（`checkin_schedules::upsert`）：
    ///     老入口没有条目 id 概念，写的就是合成的 default 条目——第一次保存会把
    ///     条目固化进 `schedules`（去重状态一并带过去，见 upsert 的存量兼容）。
    ///
    /// 关闭时调度循环继续跑，但 tick 读到总开关关会直接返回 —— 与 Node 一致
    /// （Node 的 configure 也只 start 不 stop，关闭靠 tick 早退生效）。
    pub fn configure(&self, payload: &Value) -> Result<Value, AutoCheckinConfigError> {
        let has_enabled = payload.get("enabled").is_some();
        let has_time = payload.get("time").is_some();
        let has_providers = payload.get("providers").is_some();
        // 逐家时刻 / 补签时刻也走这条兼容入口（老界面只传前三个，新界面可以全传）
        let has_times = payload.get("timeEnd").is_some()
            || payload.get("providerTimes").is_some()
            || payload.get("retryTime").is_some()
            || payload.get("retryGapMinutes").is_some()
            || payload.get("retryLimit").is_some();
        if !has_enabled && !has_time && !has_providers && !has_times {
            return Err(AutoCheckinConfigError::new("没有需要更新的字段"));
        }
        if has_enabled {
            // Node: `enabled !== undefined` → `patch.enabled = enabled === true`，
            // 也就是说 null / 字符串 / 0 都会把开关置为 false（不是「忽略」）
            let on = payload.get("enabled") == Some(&Value::Bool(true));
            write_state(json!({ "enabled": on }));
            logging::log(
                "[Checkin]",
                &format!("定时签到总开关已{}", if on { "开启" } else { "关闭" }),
            );
        }
        if has_time || has_providers || has_times {
            let mut entry = Map::new();
            entry.insert(
                "id".to_string(),
                Value::String(checkin_schedules::DEFAULT_SCHEDULE_ID.to_string()),
            );
            if has_time {
                entry.insert(
                    "time".to_string(),
                    Value::String(normalize_time(payload.get("time"))?),
                );
            }
            if let Some(value) = payload.get("providers") {
                // 勾选清单：只认注册过的提供商 id（去重、按注册顺序落盘）；
                // 一个都不勾没有意义 —— 定时到点也无账号可签，直接拒绝并说明。
                let Some(list) = value.as_array() else {
                    return Err(AutoCheckinConfigError::new("providers 必须是字符串数组"));
                };
                let known = known_schedule_targets_with_preserved(None, Some(list));
                let picked: Vec<Value> = known
                    .iter()
                    .filter(|id| list.iter().any(|item| item.as_str() == Some(id.as_str())))
                    .map(|id| Value::String(id.clone()))
                    .collect();
                if picked.is_empty() {
                    let names = known
                        .iter()
                        .map(|id| {
                            let (kind, provider) = checkin_schedules::target::parse(id);
                            match kind {
                                checkin_schedules::target::TargetKind::Daily => {
                                    provider_label(provider)
                                }
                                checkin_schedules::target::TargetKind::Campaign => {
                                    format!("{}（限时活动）", provider_label(provider))
                                }
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("、");
                    return Err(AutoCheckinConfigError::new(format!(
                        "至少勾选一个签到或活动平台（{names}）"
                    )));
                }
                entry.insert("providers".to_string(), Value::Array(picked));
            }
            for key in [
                "timeEnd",
                "providerTimes",
                "retryTime",
                "retryGapMinutes",
                "retryLimit",
            ] {
                if let Some(value) = payload.get(key) {
                    entry.insert(key.to_string(), value.clone());
                }
            }
            let existing = checkin_schedules::list()
                .into_iter()
                .find(|schedule| schedule.id == checkin_schedules::DEFAULT_SCHEDULE_ID);
            entry.entry("time".to_string()).or_insert_with(|| {
                Value::from(
                    existing
                        .as_ref()
                        .map(|schedule| schedule.time.clone())
                        .unwrap_or_else(default_time),
                )
            });
            entry.entry("providers".to_string()).or_insert_with(|| {
                json!(existing
                    .as_ref()
                    .map(|schedule| schedule.providers.clone())
                    .unwrap_or_else(default_providers))
            });
            entry.insert(
                "label".to_string(),
                Value::from(existing.map(|schedule| schedule.label).unwrap_or_default()),
            );
            // 不带 enabled：条目自己的开关保持原样（这里只改时刻/范围）
            checkin_schedules::upsert(&Value::Object(entry))
                .map_err(|error| AutoCheckinConfigError::new(error))?;
        }
        // 保证调度循环运行，并检查已到时的未执行账号；未来安排仍等待各自时刻。
        if master_enabled() {
            self.start();
        }
        Ok(self.state())
    }

    /// 账号页「全部签到」的范围：**全部提供商**。
    ///
    /// 改造前这里返回的是配置勾选的清单（`autoCheckin.providers`）——那份清单
    /// 现在属于定时条目，不该再管手动批量：条目管「定时跑哪些」，手动全量
    /// 就该把所有能签的都签了（单账号的定点签到另有 /api/accounts/{id}/checkin）。
    pub fn batch_providers(&self) -> Vec<String> {
        default_providers()
    }

    /// 立即执行一次（界面上的「立即签到」按钮走这里，与定时触发同一条路径）。
    /// 正在执行中返回 None —— 路由层翻成「签到正在执行中，请稍候」。
    pub async fn run_now(&self) -> Option<Value> {
        self.fire("手动触发").await
    }

    /// 立即执行**某条定时条目**（定时签到页每条的「立即执行」按钮）。
    ///
    /// 与到点触发同一条 fire 路径（自带全局防重与条目落账），但不要求条目
    /// 或总开关开着 —— 用户点了就是明确要跑这一条。条目不存在返回 None 与
    /// 「在跑」不可区分，路由层先查存在性（见 api::checkin_schedules）。
    pub async fn run_schedule_now(&self, id: &str) -> Option<Value> {
        let schedule = checkin_schedules::list()
            .into_iter()
            .find(|entry| entry.id == id)?;
        let reason = format!(
            "手动触发（{}）",
            checkin_schedules::display_label(&schedule)
        );
        self.fire_for(&reason, Some(id), "manual").await
    }
}

// ─── 进程级句柄（供停机路径调用 stop）─────────────────────────

/// 进程级定时签到句柄。
///
/// 为什么不用 ServerState 就够了：停机入口是 `backend::shutdown(&AppState)`，
/// 那里只有 Tauri 的应用状态，拿不到 ServerState；而 Node 版退出时明确会
/// `autoCheckin.stop()`（server.mjs 1047-1049 的 closeAll）。用进程级句柄
/// （与 config / logging 同一个模式）让停机路径能直接拿到它。
/// ServerState 里那份与全局这份是**同一实例**（bootstrap 时装入）。
static GLOBAL: OnceLock<AutoCheckin> = OnceLock::new();

/// 初始化进程级句柄（启动时调用一次，幂等）
pub fn init_global(service: AutoCheckin) -> AutoCheckin {
    let _ = GLOBAL.set(service.clone());
    service
}

/// 停掉进程级调度；未初始化时什么都不做（路由以外的调用点用）
pub fn stop_global() {
    if let Some(service) = GLOBAL.get() {
        service.stop();
    }
}
