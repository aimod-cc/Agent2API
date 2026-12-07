//! JS 语义工具函数（账号存储三兄弟共用）。
//!
//! Node 版把账号记录当普通 JS 对象读写，所以大量取值逻辑依赖 JS 的宽松语义
//! （`x || y`、`x ?? y`、`Number(x)`、`String(x)`、`JSON.stringify` 比较…）。
//! 这些函数的唯一目标就是**在 Rust 里逐条复刻那些语义**，让行为与 Node 版一致：
//! 宁可容忍脏数据（类型不对就回落），也不要报错或丢字段 —— 用户手工编辑
//! 账号记录（库里的 `data` 列，或导出文件）是明确支持的用法。
//!
//! 从 store.rs 拆出（单文件行数约定）。三处使用：store.rs / store_view.rs
//! （读写与公开形态）、store_crud.rs（增删改查）、account_transfer.rs
//! （导入导出归一）。

use serde_json::{Map, Value};

use crate::server::core::account_store::state::json_number;

/// Node 的 `jwt.slice(-4)`：取末 4 个字符（不足 4 个则整串）。
/// 供导入归一复用（tokenTail 缺省时按最终 accessToken 重算）。
pub(crate) fn token_tail_of(token: &str) -> String {
    token_tail(token)
}

/// Node 的 `text.slice(0, max)`：按字符截断（供导入归一复用）
pub(crate) fn truncate_text(text: &str, max: usize) -> String {
    truncate_chars(text, max)
}

/// Node 的 `jwt.slice(-4)`：取末 4 个字符（不足 4 个则整串）
pub(super) fn token_tail(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// Node 的 `text.slice(0, max)`：按字符截断
pub(super) fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// JS 真值判定（用于 `x || default` 与 `Boolean(x)` 的语义）：
/// null / false / 0 / "" 为假，其余（含空数组、空对象）为真。
///
/// 对账号存储之外的同层模块（core::routing 等）可见：它们要复刻同一套
/// JS 语义，复述一个几乎相同的函数不如共用一份实现。
pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|item| item != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JS `String(x)`（只对真值调用）：字符串原样、数字/布尔按字面量、
/// 其余（数组/对象）用 JSON 文本近似 —— 这些取值在实际数据里不会出现，
/// 但不能因此 panic 或丢失字段。
pub(super) fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        other => other.to_string(),
    }
}

/// JS `x || fallback`：假值（null/false/0/""）取 fallback
pub(super) fn value_or(value: Option<&Value>, fallback: Value) -> Value {
    match value {
        Some(inner) if js_truthy(inner) => inner.clone(),
        _ => fallback,
    }
}

/// JS `x ?? fallback`：只有 null / 缺失才取 fallback（空串是有效值）
pub(super) fn value_or_nullish(value: Option<&Value>, fallback: Value) -> Value {
    match value {
        Some(Value::Null) | None => fallback,
        Some(inner) => inner.clone(),
    }
}

/// 设置里的值 → 非空字符串（对应 `existing?.nickname` 这类「可能是任意类型」的取值）。
/// 返回 None 表示「未设置」，调用方据此走下一级兜底。
pub(super) fn optional_text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(other) if js_truthy(other) => Some(js_string(other)),
        _ => None,
    }
}

/// 对应 Node 的 `Number(x) || fallback`（NaN / 0 / 缺失都取 fallback）。
///
/// 已是 JSON 数字时**原样返回**（保住整数形态，见 `json_number` 的说明）；
/// 字符串则按 JS 的 `Number()` 解析后写成整数或浮点。
pub(super) fn number_or(value: Option<&Value>, fallback: Value) -> Value {
    match value {
        Some(Value::Number(number)) => {
            let parsed = number.as_f64().unwrap_or(0.0);
            if parsed.is_finite() && parsed != 0.0 {
                value.cloned().unwrap_or(fallback)
            } else {
                fallback
            }
        }
        Some(Value::String(text)) => match text.trim().parse::<f64>() {
            Ok(number) if number.is_finite() && number != 0.0 => json_number(number),
            _ => fallback,
        },
        _ => fallback,
    }
}

/// 去 `Bearer ` 前缀（大小写不敏感，至少一个空白），不匹配时原样返回
/// —— 与 Node 的 `String.replace(/^Bearer\s+/i, '')` 一致。
pub(super) fn strip_bearer_prefix(value: &str) -> String {
    const PREFIX: &str = "bearer";
    if value.len() < PREFIX.len() {
        return value.to_string();
    }
    // 用 get 而不是 split_at：凭证串里有多字节字符时，第 6 字节可能落在字符
    // 中间，直接切会 panic（release 档 `panic = "abort"`）；与 http.rs 的
    // 同名函数同一写法，切不到即原样返回。
    let Some(head) = value.get(..PREFIX.len()) else {
        return value.to_string();
    };
    let rest = &value[PREFIX.len()..];
    if !head.eq_ignore_ascii_case(PREFIX) {
        return value.to_string();
    }
    if rest.trim_start().len() == rest.len() {
        return value.to_string();
    }
    rest.trim_start().to_string()
}

/// 对照 Node 版 `pickToken`：按候选键名依次取第一个非空字符串，去掉 Bearer 前缀
pub(super) fn pick_token(payload: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(Value::String(text)) = payload.get(*key) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return strip_bearer_prefix(trimmed);
            }
        }
    }
    String::new()
}

/// 公开形态的 `maxConcurrent`（单账号并发上限）读数：记录里没有该键 = 未设置
/// = **不限**，统一输出数字 0。
///
/// 消费方（选路 `routing::max_concurrent_of` 与前端账号菜单）按「0 = 不限」
/// 解释，所以缺键与显式 0 在语义上等价；公开形态统一成恒有的数字键，
/// 前端不必再判「字段存不存在」。
///
/// 取值口径**只写这一份**，且各家的公开形态**不再自己写这个键**：一律由
/// `store_view::public_account` 在按 provider 分派之后统一注入（与
/// `hasCredentials` / `checkinAt` 同处）。从前它是各家公开形态里的逐条
/// `insert`，于是「逐字段白名单」那几家（monkeycode / antigravity / officeace）
/// 漏掉了它 —— 缺键在选路里被当成 0 = 不限，**并发上限静默失效**。
pub(crate) fn max_concurrent_public(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

/// 公开形态的 `maxRpm`（每分钟最大请求数）：缺键或 0 均表示不限。
pub(crate) fn max_rpm_public(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .map(|n| n.min(super::store_crud::MAX_RPM_LIMIT))
        .unwrap_or(0)
}

/// 公开形态的 `rpmWaitSeconds`（超出 RPM 后的最长排队等待秒数）：缺键按默认 60 秒。
pub(crate) fn rpm_wait_seconds_public(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .map(|n| n.min(super::store_crud::MAX_RPM_WAIT_SECONDS))
        .unwrap_or(super::store_crud::DEFAULT_RPM_WAIT_SECONDS)
}

/// 公开形态出口的 `maxConcurrent`：在 [`max_concurrent_public`] 之上套上
/// 「本家默认并发」的口径。
///
/// CodeArts **没有「不限」这个选项**，记录上的 0（含从未
/// 设置过）由上游解释成「按默认并发」（准入闸 `SessionGate::limit_for` 读的是
/// 同一个数），所以公开形态要报出 3 而不是 0 —— 否则选路读到的 0 等于不限，
/// `routing::at_concurrency_limit` 不会在本家满员时跳过这个账号，请求照发、
/// 第 4 个被上游回 **409**，而 409 是账号级冲突、不触发降级换号，客户端拿到一个
/// 「明明有别家空着却报错」的结果。
///
/// ── 这两个数字为什么写在网关里 ──────────────────────────────
/// 它们是**选路参数**（网关据此决定「这个账号还能不能进」），不是上游协议知识：
/// 准入闸在插件里按同一个数拦，公开形态在这里按同一个数报，两边必须一致。
///
/// ── 只把 0 换成默认，不取大（曾经写成 `max(配置, 3)` 的教训）──────────
/// 取大把**合法的 1 / 2** 也一起抬成了 3：库里存的是 1、准入闸按 1 拦，界面和
/// 选路却读到 3。界面表现为「设成 1、保存后还是 3」；选路表现为在途 1 个仍被
/// 选中、进门被 409 挡回，而有状态路径的 409 不换号 —— 设 1 反而比设 3 更容易
/// 撞错误。同理要按准入闸的上限 [`MAX_SESSION_LIMIT`] 截断：存储层放行 0–999
/// （所有家共用一条写入闸），闸门只认到 64，公开形态若报 999，选路会以为还有
/// 935 个空位。
///
/// 脚本插件可申报自己的默认并发；只有账号未配置正数上限时采用，和宿主准入一致。
/// 未申报默认值的其他提供商仍以 0 表示不限。
/// CodeArts 的默认并发（上游对每账号只给 3 路会话；插件侧的准入闸读同一个数）。
const CODEARTS_DEFAULT_SESSION_LIMIT: u32 = 3;
/// CodeArts 的并发上限（准入闸只认到这个数；存储层放行 0–999，报原值会让选路
/// 误判余量）。
const CODEARTS_MAX_SESSION_LIMIT: u32 = 64;

pub(crate) fn max_concurrent_public_for(provider: &str, value: Option<&Value>) -> u64 {
    let configured = max_concurrent_public(value);
    if provider != super::codearts_accounts::CODEARTS_PROVIDER_ID {
        if crate::server::core::plugin_host::wasm::owns(provider) {
            if let Some(limit) = crate::server::core::plugin_host::wasm::managed_task::account_concurrency_limit(provider) {
                return if configured > 0 { configured.min(limit) } else { limit };
            }
        }
        let declared = crate::server::core::plugin_host::account_features_of(provider)
            .and_then(|features| features.concurrency_default).map(u64::from).unwrap_or(0);
        return if configured > 0 { configured } else { declared };
    }
    if configured == 0 {
        u64::from(CODEARTS_DEFAULT_SESSION_LIMIT)
    } else {
        configured.min(u64::from(CODEARTS_MAX_SESSION_LIMIT))
    }
}

/// 取对象成员；非对象（含数组）一律当空表 —— 对 `payload.auth` / `payload.account`
/// 这类访问而言，与 Node 读出 undefined 的结果等价。
pub(super) fn object_or_empty(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::strip_bearer_prefix;

    /// 回归：`Bearer ` 前缀的切点落在多字节字符中间时不得 panic。
    ///
    /// 取值来自账号记录里的 accessToken（手工编辑、导入、旧登录态迁移都可能
    /// 带进脏数据）。旧实现判完字节长度 ≥ 6 就 `split_at(6)`：`abcde😀xxx` 的
    /// 第 6 字节落在 emoji 中间 → panic；release 档 `panic = "abort"`，会带走
    /// 整个进程。不是 Bearer 前缀就原样返回。
    #[test]
    fn strip_bearer_prefix_keeps_multibyte_token_without_panicking() {
        assert_eq!(strip_bearer_prefix("abcde😀xxx"), "abcde😀xxx");
    }

    /// 真带 Bearer 前缀时照常剥掉，不能被上面的修复误伤。
    #[test]
    fn strip_bearer_prefix_strips_bearer_prefix_without_panicking() {
        assert_eq!(strip_bearer_prefix("Bearer abc.def"), "abc.def");
    }
}
