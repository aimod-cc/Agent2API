//! 手动、批量与自动余额查询共用按账号隔离的任务。每条完成后立即落库；
//! 配置变化、取消和替换使旧任务失效，结果提交与限制器判定使用同一份有效配置。
//! 单次上游超时之外，整轮查询还有独立的总时限，重试不能越过该时限。

use serde_json::{json, Value};

use crate::server::core::account_store::AccountStore;
use crate::server::core::limiter;
use crate::server::core::usage_records;

use crate::server::logging;

pub(crate) mod config;
pub(crate) mod diagnostics;
pub mod jobs;
pub(crate) mod network;
mod query;
mod recovery;
mod queue;
mod run;
pub(crate) mod schedule;

pub(crate) use schedule::note_account_activity;

use query::UsageFailure;

pub(crate) fn current_query_deadline() -> Option<tokio::time::Instant> {
    QUERY_DEADLINE.try_with(|deadline| *deadline).ok().flatten()
}

tokio::task_local! {
    static QUERY_ACCOUNT: Option<(String, String)>;
    static QUERY_DEADLINE: Option<tokio::time::Instant>;
    static QUERY_CANCEL: Option<tokio_util::sync::CancellationToken>;
}

pub(crate) async fn scope_query_deadline<F: std::future::Future>(deadline: Option<tokio::time::Instant>, work: F) -> F::Output {
    QUERY_DEADLINE.scope(deadline, work).await
}

pub(crate) fn account_query_deadline(provider: &str, account: &str) -> Option<tokio::time::Instant> {
    is_account_query(provider, account).then(|| QUERY_DEADLINE.try_with(|deadline| *deadline).ok().flatten()).flatten()
}

pub(crate) async fn scope_query_cancel<F: std::future::Future>(
    cancel: Option<tokio_util::sync::CancellationToken>,
    work: F,
) -> F::Output {
    QUERY_CANCEL.scope(cancel, work).await
}

pub(crate) fn account_query_cancel(provider: &str, account: &str) -> Option<tokio_util::sync::CancellationToken> {
    is_account_query(provider, account)
        .then(|| QUERY_CANCEL.try_with(Clone::clone).ok().flatten())
        .flatten()
}

pub(crate) async fn scope_account_query<F: std::future::Future>(
    provider: &str,
    account: &str,
    active: bool,
    work: F,
) -> F::Output {
    QUERY_ACCOUNT.scope(active.then(|| (provider.to_string(), account.to_string())), work).await
}

pub(crate) fn is_account_query(provider: &str, account: &str) -> bool {
    !provider.is_empty() && !account.is_empty() && QUERY_ACCOUNT.try_with(|current| {
        current.as_ref().is_some_and(|(owner, id)| owner == provider && id == account)
    }).unwrap_or(false)
}

/// 目标集合解析失败。
///
/// core 不认识 axum，因此这里带 `message` / `status_code` 两个字段，由 api 层
/// 转成管理信封的响应 —— 而不是在 core 里造一个 `Response`。
#[derive(Clone, Debug)]
pub struct TargetError {
    pub message: String,
    pub status_code: u16,
}

/// 批量操作的目标集合：**全部可用账号**（`available: false` 的除外），外加
/// 被跳过的数量。
///
/// `provider`：`Some(id)` 只取该家；`None` 跨四家取（**余额查询**用它 ——
/// 四家的余额接口各不相同、由各自适配器负责）。显式指定 id 时**不做过滤**
/// （与「显式指定就执行」的既有语义一致）。
///
/// ── 为什么不再按 `enabled` 过滤 ─────────────────────────────
/// 禁用只表示「不参与转发」，与「这个账号还剩多少」无关 —— 与单查路径
/// （`?id=`）的既有口径一致。按启用状态把批量 / 定时这一轮挡掉，界面上那些
/// 行就永远是「未查询」，用户只能逐个手点「余额」按钮才看得到读数：定时查询
/// 等于白跑（真实反馈：账号大多处于禁用状态时，余额列看起来像从没查过）。
///
/// 从 `api::accounts` 下沉（原 `resolve_batch_targets`）：它是纯粹的数据判定，
/// 不含任何 HTTP 语义，而「定时查询积分」必须与手动查询用**同一份口径**
/// —— 两条路径各写一份，「跳过了几个账号」这种算法迟早会漂。
///
/// 返回 `(targets, skipped)`：`skipped` 是「范围内**不可用**
/// （`available: false`）的数量」—— 那些账号连凭证都不完整，查询只会稳定
/// 失败，所以不进目标集合（与「已知必然失败就别发请求」同一取舍）。
pub fn resolve_batch_targets(
    store: &AccountStore,
    provider: Option<&str>,
    id: Option<&str>,
) -> Result<(Vec<Value>, usize), TargetError> {
    let accounts = take_accounts(store.list_accounts());
    resolve_batch_targets_from(accounts, provider, id)
}

/// list_accounts 的结果是独占 JSON；直接取出数组而不是逐条深复制。
fn take_accounts(mut snapshot: Value) -> Vec<Value> {
    match snapshot.get_mut("accounts").map(Value::take) {
        Some(Value::Array(accounts)) => accounts,
        _ => Vec::new(),
    }
}

/// 与 [`resolve_batch_targets`] 同一份口径，只是账号集合由调用方给（**不读库**）。
///
/// `sweep_due` 每 10 秒已经为了 Token 事实表读过一次全量账号（`list_accounts()`
/// 要整表读 `accounts.data`、逐个解密 + 解析），原来 `resolve_batch_targets` 又整表
/// 读一遍 —— 同一轮里把这份数据读盘解密两遍，账号多、数据大时这不是小开销。
/// 走快照入口后只剩一次，判定逻辑仍是同一份实现，两条路径不会漂。
pub fn resolve_batch_targets_from(
    accounts: Vec<Value>,
    provider: Option<&str>,
    id: Option<&str>,
) -> Result<(Vec<Value>, usize), TargetError> {
    // provider 缺失的账号按默认 provider 归属（与 store 的兜底口径一致：
    // 旧记录没有这个字段），否则它们会在两种过滤下都被漏掉
    let in_scope = |account: &Value| match provider {
        None => true,
        Some(provider) => {
            account
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or(crate::server::core::providers::DEFAULT_PROVIDER_ID)
                == provider
        }
    };
    let is_available = |account: &Value| {
        account.get("available").and_then(Value::as_bool).unwrap_or(true)
    };
    if let Some(id) = id.filter(|value| !value.is_empty()) {
        let found: Vec<Value> = accounts
            .into_iter()
            .filter(|account| account.get("id").and_then(Value::as_str) == Some(id))
            .collect();
        if found.is_empty() {
            return Err(TargetError { message: "账号不存在".to_string(), status_code: 404 });
        }
        return Ok((found, 0));
    }
    // 目标集合 = 范围内全部**可用**账号（不看 enabled，见函数头）；
    // skipped 记的是范围内不可用的数量，供界面说清「为什么少了几行」
    let (mut targets, mut skipped) = (Vec::new(), 0usize);
    for account in accounts.into_iter().filter(|account| in_scope(account)) {
        if is_available(&account) {
            targets.push(account);
        } else {
            skipped += 1;
        }
    }
    Ok((targets, skipped))
}

pub(crate) fn is_verification_required(code: Option<&str>) -> bool {
    crate::server::core::account_error_semantics::is_verification_required(None, code)
}

pub(crate) fn is_usage_notice_code(code: Option<&str>) -> bool {
    crate::server::core::account_error_semantics::is_usage_notice(None, code)
}

pub(super) fn no_usage_retry_for(provider: Option<&str>, code: Option<&str>) -> bool {
    recovery::requires_action(code)
        || crate::server::core::account_error_semantics::is_no_usage_retry(provider, code)
}

#[cfg(test)]
fn no_usage_retry(code: Option<&str>) -> bool {
    no_usage_retry_for(None, code)
}

fn clear_relogin_after_usage_auth_proven(
    store: &AccountStore,
    provider_id: &str,
    id: &str,
    evidence: &str,
) {
    if id.is_empty()
        || provider_id == "codearts"
        || crate::server::core::providers::subscriptions::contains(provider_id)
    {
        return;
    }
    if store.needs_relogin(id) {
        crate::server::core::credential_maintenance::note_refresh_success(store, id);
        logging::log(
            "[Usage]",
            &format!("账号 {id} {evidence}，已清除「需要重新登录」标记"),
        );
    }
}

fn error_proves_auth_alive(error: &crate::server::errors::GatewayError) -> bool {
    crate::server::core::account_error_semantics::error_proves_auth_alive(None, error)
}

/// 查询一个账号的余额 / 积分（**按账号所属 provider 分流到适配器**）。
///
/// ── 401：刷新后重试一次，但**只有能刷新的家才有这一步** ────────
/// 「401 说明 token 被服务端拒绝而非临期」——Node 版据此才走刷新重试，其它错误
/// 直接返回；四家的刷新协议各不相同，统一走 `refresh_access_token`（force 语义）。
///
/// 先问 `supports_refresh()` 是 **CatPaw 跳过重试的依据**：它上游没有刷新接口
/// （`X-Passport-Token` 过期只能在桌面端重新登录，见 `catpaw/adapter.rs`），对它
/// 的 401 做刷新重试会稳定失败，把一条「凭证过期」变成两条错误（刷新失败的信息
/// 盖住真正原因，用户反而看不出该做什么）。
///
/// 有刷新能力的家若刷新本身也失败，**两句都报**（原始 401 的原因 + 刷新失败的
/// 上游说明 + 「重新登录」这条出路），不再让刷新那句盖掉原始原因 —— 只给
/// `authorization_verify_error` 这种上游术语，用户看不出该做什么。
///
/// workbuddy 也走适配器：它的 `query_usage` 转调既有计费服务（结果形状不变）。
async fn query_usage_inner(
    store: &AccountStore,
    provider_id: &str,
    id: &str,
    refresh_available: &mut bool,
) -> Result<Value, UsageFailure> {
    // 自定义提供商（含「预置 API」卡片建的那些）走**余额方案**那条路：它们
    // 没有 `ProviderKind`（不在注册表里），只有提供商记录上的 `balanceScheme`
    // （七种方案见 `providers::custom::balance`）。这条分支必须在下面那句
    // 「未知的提供商」之前 —— 否则自定义账号会稳定撞上它。
    if crate::server::core::custom_providers::is_custom_provider_id(provider_id) {
        // 这家没有续期协议（四条链路都是静态凭证或账号密码），因此没有
        // 401 刷新重试那一步 —— 有的话反而会把「凭证不对」变成两条错误
        return crate::server::core::providers::custom::balance::query_usage(store, id)
            .await
            .map_err(|error| UsageFailure::Request(error.message, error.code, error.status_code));
    }
    // 注册表里没有的 id（前端比后端新、或手改过的账号文件）：明确报「未知的
    // 提供商」，不猜成任何一家（与全仓的 provider 口径一致）。
    //
    // ── 插件家在这里分流 ────────────────────────────────────────
    // 它们的 id 不在枚举里，但**在运行时注册表里** —— 用 `adapter_by_id`
    // 同时覆盖两类，而不是只认 `kind_from_id`（那会让插件家的余额查询
    // 报「未知的提供商」，而界面上明明有那张卡片）。
    let Some(adapter) = crate::server::core::providers::adapter::adapter_by_id(provider_id) else {
        return Err(UsageFailure::Request(
            format!("未知的提供商 {provider_id}，无法查询余额"),
            None,
            501,
        ));
    };
    query_usage_with_adapter(store, adapter.as_ref(), provider_id, id, refresh_available).await
}

async fn query_usage_with_adapter(
    store: &AccountStore,
    adapter: &dyn crate::server::core::providers::adapter::ProviderAdapter,
    provider_id: &str,
    id: &str,
    refresh_available: &mut bool,
) -> Result<Value, UsageFailure> {
    let query_before = store.credential_stamp(id);
    match adapter.query_usage(store, id).await {
        Ok(usage) => {
            clear_relogin_after_usage_auth_proven(store, provider_id, id, "余额查询成功");
            Ok(usage)
        }
        Err(error) => {
            if crate::server::core::account_error_semantics::error_proves_auth_alive(
                Some(provider_id),
                &error,
            ) {
                clear_relogin_after_usage_auth_proven(
                    store,
                    provider_id,
                    id,
                    "余额查询已通过登录鉴权（仅账号验证或资格受限）",
                );
            }
            if crate::server::core::account_error_semantics::is_relogin_required(
                Some(provider_id),
                &error,
            ) {
                crate::server::core::credential_maintenance::note_refresh_failure_for(
                    store,
                    Some(provider_id),
                    id,
                    query_before,
                    &error,
                );
                return Err(UsageFailure::Request(error.message, error.code, error.status_code));
            }
            // 不支持刷新的家直接返回原错误（CatPaw：重试必然失败，见上）
            if error.status_code != 401 || !adapter.supports_refresh() || store.needs_relogin(id) || !*refresh_available {
                return Err(UsageFailure::Request(error.message, error.code, error.status_code));
            }
            *refresh_available = false;
            if let Some(trace) = diagnostics::current() {
                trace.failed(&error.message, error.code.as_deref(), error.status_code);
            }
            if !diagnostics::retry_fits(std::time::Duration::ZERO) {
                return Err(UsageFailure::Request(error.message, error.code, error.status_code));
            }
            let refresh_before = store.credential_stamp(id);
            match adapter.refresh_access_token(store, id).await {
                Ok(_) => crate::server::core::credential_maintenance::note_refresh_success(store, id),
                Err(refresh_error) => {
                    crate::server::core::credential_maintenance::note_refresh_failure_for(
                        store,
                        Some(provider_id),
                        id,
                        refresh_before,
                        &refresh_error,
                    );
                    // 刷新失败时**原始错误不能丢**：401 的两种含义（token 临期 /
                    // 登录态已被上游作废）在界面上是两件不同的事，只留刷新接口那句
                    // 上游术语（小浣熊是 `authorization_verify_error`）用户既看不懂、
                    // 也不知道该做什么。两句都给出，并明确「重新登录」这条出路
                    // ——这里能走到刷新，说明这家有续期能力，凭证失效的解法就是换一份。
                    if recovery::requires_action(refresh_error.code.as_deref()) {
                        return Err(UsageFailure::Request(refresh_error.message, refresh_error.code, refresh_error.status_code));
                    }
                    return Err(UsageFailure::Request(
                        format!(
                            "{}；自动续期也失败：{}（登录态可能已被上游作废，请重新登录或重新导入该账号的凭证）",
                            error.message, refresh_error.message
                        ),
                        refresh_error.code.or(error.code),
                        refresh_error.status_code,
                    ));
                }
            }
            let retry_before = store.credential_stamp(id);
            adapter
                .query_usage(store, id)
                .await
                .map_err(|retry| {
                    if crate::server::core::account_error_semantics::is_relogin_required(
                        Some(provider_id),
                        &retry,
                    ) {
                        crate::server::core::credential_maintenance::note_refresh_failure_for(
                            store,
                            Some(provider_id),
                            id,
                            retry_before,
                            &retry,
                        );
                    }
                    UsageFailure::Request(retry.message, retry.code, retry.status_code)
                })
        }
    }
}

/// 这条账号是不是**访客形态**（公开形态上的 `isGuest`）。
///
/// 判据只读公开形态：插件账号由插件的 `account_view` 给，存量内置记录由
/// `store_view::public_account` 注入（见 `chatglm_accounts::guest_of_record`）。
/// 网关不解析凭证，所以这里不自己看 JWT。
fn is_guest(account: &Value) -> bool {
    account.get("isGuest").and_then(Value::as_bool) == Some(true)
}

/// 该账号所属 provider 是否声明了余额能力（`ProviderAdapter::supports_usage`），
/// **并且**这条账号本身有余额可查。
///
/// 为什么批量查询要过滤掉「不支持」的家：不支持的实现会给**每个账号**产出一行
/// 501 —— 用户看到一片红，而那不是故障、只是能力缺失（当前四家都支持，
/// 但注册表是可扩展的）。判据是各家的恒定能力声明，不是这次请求成不成功。
/// 未知 provider id 一并跳过；显式指定 id 的调用路径仍会走到那条明确报错。
///
/// 自定义提供商（含「预置 API」卡片建的那些）**不在注册表里**，能力来自提供商
/// 记录上的余额方案（`balanceScheme`，七种方案见 `providers::custom::balance`）：
/// 有方案 = 这一家有余额查询（凭证没配上时那次查询给「未配置」，不是不支持）。
///
/// ── 访客账号排除在这条判据之外（2026-10）─────────────────────
/// 智谱清言的访客没有积分体系（上游那几个接口对访客一律 401），查询的结果
/// **恒定为失败**，唯一的产物是余额列上一格红字。它不是「这次没查到」，而是
/// 「这条账号不存在可查的东西」—— 与「这家没有余额概念」是同一档事实，
/// 所以按账号形态一并排除：自动调度不再给它排期、批量查询不再把它算进分母。
/// 单账号路径（`?id=`）**不**过这条判据（见 `query_all`），用户手点那一行时
/// 仍会得到插件给的中性说明，而不是一个说不清理由的静默。
pub(crate) fn supports_usage(account: &Value) -> bool {
    if is_guest(account) {
        return false;
    }
    let provider_id = account
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(crate::server::core::providers::DEFAULT_PROVIDER_ID);
    supports_usage_provider(provider_id)
}

pub(crate) fn supports_usage_provider(provider_id: &str) -> bool {
    if crate::server::core::custom_providers::is_custom_provider_id(provider_id) {
        return crate::server::core::providers::custom::balance::supports_usage(provider_id);
    }
    // 用 `adapter_by_id` 而不是 `kind_from_id`：插件家的 id 不在枚举里，
    // 但它们同样声明了 `supports_usage`（见上面那条注释）。
    crate::server::core::providers::adapter::adapter_by_id(provider_id)
        .map(|adapter| adapter.supports_usage())
        .unwrap_or(false)
}

pub fn refresh_configuration(store: &AccountStore) { jobs::reconcile(store); }

/// 转发遇到上游明确报余额/积分不足时，触发一次带防抖（15 秒）的异步余额补查，
/// 尽快把真实余额读数拉平并与账号级余额暂停水位线对齐，避免阻塞当前转发链路。
pub(crate) fn refresh_after_balance_error(store: &AccountStore, account_id: &str) {
    if account_id.is_empty() {
        return;
    }
    const DEBOUNCE_MS: i64 = 15_000;
    let now = logging::now_ms();
    if now.saturating_sub(usage_records::load(account_id).last_attempt_at) < DEBOUNCE_MS {
        return;
    }
    let Some(account) = store.route_account(account_id) else {
        return;
    };
    if !supports_usage(&account)
        || account.get("needsRelogin").and_then(Value::as_bool) == Some(true)
        || recovery::waiting_for_change(store, account_id)
    {
        return;
    }
    let store = store.clone();
    crate::spawn_task(async move {
        let _ = run::start(&store, &account, false, false);
    });
}

pub fn start_queries(store: &AccountStore, id: Option<&str>, replace: bool) -> Result<Value, TargetError> {
    let single = id.filter(|value| !value.is_empty());
    let (targets, skipped) = resolve_batch_targets(store, None, single)?;
    let targets: Vec<_> = targets.iter().filter(|account| single.is_some() || supports_usage(account)).collect();
    let queries: Vec<Value> = targets.iter().filter_map(|account| run::start(store, account, replace, true).map(|job| job.state())).collect();
    if queries.len() != targets.len() {
        return Err(TargetError { message: "部分余额查询未能启动，请检查账号与数据库状态".to_string(), status_code: 503 });
    }
    Ok(json!({ "queries": queries, "skipped": skipped }))
}

pub fn start_queries_for_ids(store: &AccountStore, ids: &[String], replace: bool) -> Result<Value, TargetError> {
    let mut seen = std::collections::HashSet::new();
    let ordered: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !id.is_empty() && seen.insert(*id)).collect();
    if ordered.is_empty() {
        return Ok(json!({ "queries": [], "skipped": 0 }));
    }
    let snapshot = store.list_accounts();
    let accounts: Vec<Value> = snapshot
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let by_id: std::collections::HashMap<&str, &Value> = accounts
        .iter()
        .filter_map(|account| account.get("id").and_then(Value::as_str).map(|id| (id, account)))
        .collect();
    let mut targets = Vec::new();
    let mut skipped = 0usize;
    for id in ordered {
        let Some(account) = by_id.get(id).copied() else {
            skipped += 1;
            continue;
        };
        let available = account.get("available").and_then(Value::as_bool).unwrap_or(true);
        if available && supports_usage(account) {
            targets.push(account);
        } else {
            skipped += 1;
        }
    }
    let queries: Vec<Value> = targets.iter().filter_map(|account| run::start(store, account, replace, true).map(|job| job.state())).collect();
    if queries.len() != targets.len() {
        return Err(TargetError { message: "部分余额查询未能启动，请检查账号与数据库状态".to_string(), status_code: 503 });
    }
    Ok(json!({ "queries": queries, "skipped": skipped }))
}

pub async fn query_all(store: &AccountStore, id: Option<&str>) -> Result<Value, TargetError> {
    let single = id.filter(|value| !value.is_empty());
    let (targets, skipped) = resolve_batch_targets(store, None, single)?;
    let queries: Vec<_> = targets.iter().filter(|account| single.is_some() || supports_usage(account))
        .filter_map(|account| run::start(store, account, false, true)).map(jobs::wait).collect();
    let results = futures::future::join_all(queries).await;
    Ok(json!({ "results": results, "skipped": skipped }))
}

/// 强制启动一次单账号实时额度刷新并等待完成（供预热后核验倒计时状态使用）。
pub async fn refresh_account_now(store: &AccountStore, id: &str) -> Result<Value, TargetError> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(TargetError { message: "账号不存在".to_string(), status_code: 404 });
    }
    let (targets, _) = resolve_batch_targets(store, None, Some(trimmed))?;
    let Some(account) = targets.first() else {
        return Err(TargetError { message: "账号不存在".to_string(), status_code: 404 });
    };
    let Some(job) = run::start(store, account, true, true) else {
        return Err(TargetError { message: "余额查询未能启动，请检查账号与数据库状态".to_string(), status_code: 503 });
    };
    Ok(jobs::wait(job).await)
}

// ─── Token 限制器的自动禁用钩子 ──────────────────────────────

/// 「Token 限额自动禁用」钩子：sweeper 每轮（10 秒）在窗口事实刷新后判定。
///
/// 命中条件（三条全要）：
///   1. 账号启用中（幂等：已禁用的账号不再执行、不再重复打日志）；
///   2. 配了启用的 Token **disable** 规则（skip 档不归它管 —— 选路过滤在拦）；
///   3. 当前窗口消耗 ≥ 阈值（事实表由上一行 `refresh_token_facts` 刚刷新过，
///      请求收尾还有增量记账兜着，读数最多旧 10 秒 —— 对硬动作足够）。
///
/// 禁用走 `update_account` 既有写路径（与手动禁用同一入口，「已禁用」的变更
/// 日志照常出现），再补一条说明原因的日志。**不自动恢复**：窗口重置也保持
/// 禁用，需手动启用 —— 与余额禁用档同一语义（原型评审定的口径）。
fn enforce_token_disable(store: &AccountStore, accounts: &[Value], now: i64) {
    let facts = limiter::token_facts();
    for account in accounts {
        if account.get("limiterGroups").is_some() { continue; }
        if matches!(account.get("enabled"), Some(Value::Bool(false))) {
            continue;
        }
        let Some(id) = account.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some((rule, used)) = limiter::token_disable_hit(account, &facts, now) else {
            continue;
        };
        let display = account
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        match store.update_account(id, &json!({ "enabled": false })) {
            Ok(_) => logging::log_with_level(
                "[Usage]",
                &format!(
                    "账号「{display}」{}消耗 {} Token 达到上限 {}，已自动禁用（重置也不恢复，请手动启用）",
                    if rule.reset == limiter::LimiterReset::Daily {
                        "今日".to_string()
                    } else {
                        format!("{}内", limiter::describe_period(rule.period))
                    },
                    used,
                    rule.threshold,
                ),
                "warn",
            ),
            Err(error) => logging::verbose(
                "[Usage]",
                &format!("账号 {id} Token 限额自动禁用失败：{}", error.message),
            ),
        }
    }
}

// ─── 每账号自动查询的心跳调度 ────────────────────────────────

/// 心跳判定间隔：10 秒（与 `scheduled_tasks` 的 tick 同一量级）。
/// 账号间隔下限是 30 秒，这个粒度意味着「到点后最多晚 10 秒查询」——
/// 用户感知不到，空转代价只是每 10 秒一次读库（到期判定全部在内存与
/// 记录表的小查询里）。
pub const SWEEP_TICK_MS: u64 = 10_000;

/// 起动每账号自动查询的心跳循环（`ServerState::bootstrap` 调一次，进程内
/// 只有这一个循环）。循环体：扫到期账号 → 占位 → 并发查询 → 落记录 → 钩子。
pub fn spawn_sweeper(store: AccountStore) {
    crate::spawn_task(async move {
        loop {
            sweep_due(&store).await;
            tokio::time::sleep(std::time::Duration::from_millis(SWEEP_TICK_MS)).await;
        }
    });
}

/// 一轮清扫：查一遍「配置了自动查询且到期」的账号。
///
/// 到期判定（`usage_records::query_interval_of` + 记录的 `last_attempt_at`）
/// 是「记录 + 配置」的纯函数，见模块头 —— 这里没有任何内存排期可丢。
/// 批量查询排除 `supports_usage == false` 的家（避免一整片 501，与手动批量
/// 同口径）；没凭证的账号**不排除**：那是本地就能给出的失败结论，写进记录
/// 让界面如实显示「没有可用凭证」，与手动批量同一行为。
///
/// ── Token 限制器的两件事也在这一轮做（先于「没有到期账号」的早退）──
///   ① **全量刷新窗口事实**（`limiter::refresh_token_facts`）：按启用中的全部
///      Token 周期把当前窗口的每账号消耗重算一遍 —— 窗口翻页后的旧读数由此
///      归零，新配的规则由此进表；10 秒一轮，走 schema v9 的聚合索引。
///   ② **Token 自动禁用判定**（`enforce_token_disable`）：disable 档命中
///      （当前窗口消耗 ≥ 阈值）就把账号禁用 —— 与余额禁用同一条硬动作语义。
async fn sweep_due(store: &AccountStore) {
    // 这一整块是同步重活（整表读账号并解密解析、限流事实重算、Token 事实聚合），
    // 原来直接跑在 Tokio 的异步 worker 上：账号多、数据大时一轮就能把这个 worker
    // 占住上秒，在跑的流式转发跟着卡住。放进 blocking 池，异步 worker 不再被占。
    let store = store.clone();
    let blocking_store = store.clone();
    let candidates = tokio::task::spawn_blocking(move || {
        usage_records::prune_orphans();
        let now = logging::now_ms();
        // 全量账号快照（不看启用 / 可用）：Token 事实表要覆盖所有配了规则的账号，
        // 包括禁用的 —— 用户重新启用时读数已经在，不用等下一轮刷新才生效
        let all_accounts = take_accounts(blocking_store.list_accounts());
        limiter::refresh(&all_accounts);
        limiter::enforce_disable(&blocking_store, &all_accounts);
        let kinds = limiter::enabled_token_kinds(&all_accounts);
        if !kinds.is_empty() {
            limiter::refresh_token_facts(&kinds);
            enforce_token_disable(&blocking_store, &all_accounts, now);
        }
        // 系统高负载或虚拟内存紧张时暂停自动用量轮询，防止继续触发脚本插件或网络请求。
        if crate::server::core::runtime_capacity::limits().background == 0 {
            return None;
        }
        let records = usage_records::cached_snapshot();
        // 移交上面那份快照，不再整表读一遍账号，也不深复制每个可用账号。
        // 上面限制器仍读取完整账号集合，调度、配额和过滤语义不变。
        let candidates: Vec<(Value, i64, i64)> = match resolve_batch_targets_from(all_accounts, None, None) {
            Ok((targets, _skipped)) => targets,
            Err(_) => return None, // 目标集合解析失败（库不可用等）：这一轮什么都不做
        }
        .into_iter()
        .filter(supports_usage)
        .filter(|account| !crate::server::core::plugin_host::operations::active_for_provider(
            account.get("provider").and_then(Value::as_str).unwrap_or("")))
        .filter(|account| account.get("needsRelogin").and_then(Value::as_bool) != Some(true))
        .filter_map(|account| {
            let interval = usage_records::query_interval_of(&account)?;
            let id = account.get("id").and_then(Value::as_str)?;
            if recovery::waiting_for_change(&blocking_store, id) { return None; }
            let last_attempt_at = records.get(id).map(|record| record.last_attempt_at).unwrap_or(0);
            Some((account, interval, last_attempt_at))
        })
        .collect();
        Some((candidates, now))
    })
    .await
    .ok()
    .flatten();
    let Some((candidates, now)) = candidates else { return };
    // 到期排序及逐项占位同样含同步数据库读写。延续本轮原有发车顺序，
    // 但在多线程运行时让这段工作退出异步 worker，避免大量到期账号拖慢流式转发。
    crate::server::core::blocking::in_place(|| {
        let due = schedule::select_due(candidates, now);
        for account in &due {
            run::start(&store, account, false, false);
        }
    });
}

// ─── 快照（前端 20 秒轮询的读点）─────────────────────────────

/// 各账号最近一次的查询结论（**出口已做两类过滤**）。从未查过时给
/// `{at: 0, results: [], skipped: 0}` —— 界面据此显示「还没有查询结果」，
/// 而不是把空数组当成「一个账号都没有」。
///
/// 形状与手动查询响应兼容（前端 `applyBalances` 同一份解析），每行的 `at`
/// 表示本次尝试时刻，`lastSuccessAt` 表示最近成功时刻。失败保持 `usage: null`，
/// 历史成功读数另放在 `lastUsage`，不能因历史读数存在就抹掉本次错误。
///
/// ── Token 限制器读数（`tokenAt` / `tokenUsage`）──────────────
/// 余额读数只在查询到期时变化，`at` 不动就说明整份快照没新东西；Token 周期
/// 消耗随每条请求变化，所以另带自己的时刻 `tokenAt`（恒为本次计算时刻，前端
/// 按它判断要不要应用），与余额的 `at` 各走各的。`tokenUsage` 按账号给启用中
/// 的每个 Token 周期一项 `{period, windowStart, used}`（内存事实表投影，零
/// SQL；事实由心跳 10 秒刷新 + 请求收尾增量记账兜着）。
///
/// 出口不返回已删除账号和访客账号的行。
/// 修改代理、凭证或账号资料不代表余额查询成功，失败记录不能因此隐藏；
/// 只有后续成功的余额查询才能清除失败状态，历史读数和成功时间保持原样。
///
/// 访客没有积分体系（见 `supports_usage` 的说明），其历史失败记录也不返回。
pub fn snapshot(store: &AccountStore) -> Value {
    snapshot_with_rev(store, None)
}

pub fn snapshot_with_rev(store: &AccountStore, expected_results_rev: Option<&str>) -> Value {
    let queries = jobs::states(store);
    let records = usage_records::cached_snapshot();
    let cached = store.routing_snapshot();
    let mut sorted_accounts: Vec<Value> = cached.public_accounts.iter().map(|a| a.as_ref().clone()).collect();
    sorted_accounts.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let results_rev = crate::server::api::accounts_usage_snapshot::results_revision(&sorted_accounts, &records);
    let results_unchanged = expected_results_rev == Some(results_rev.as_str());
    let mut rows = Vec::new();
    let mut at = 0i64;
    for (id, record) in records.iter() {
        let Some(account) = cached.public_by_id.get(id.as_str()) else { continue };
        if is_guest(account) {
            continue;
        }
        at = at.max(record.last_attempt_at);
        if results_unchanged {
            continue;
        }
        let name = account.get("name").cloned().unwrap_or(Value::Null);
        if let Some(error) = record.error.as_deref() {
            let last_usage = record.usage.as_ref().map(usage_records::compact_for_snapshot);
            rows.push(json!({
                "id": id,
                "name": name,
                "usage": Value::Null,
                "error": error,
                "code": record.code,
                "diagnostics": record.diagnostics,
                "at": record.last_attempt_at,
                "lastUsage": last_usage,
                "lastSuccessAt": record.last_success_at,
                "requestId": record.query_request_id,
                "stale": !record.query_config.is_empty() && account.get("usageConfigKey").and_then(Value::as_str) != Some(record.query_config.as_str()),
            }));
        } else if let Some(usage) = record.usage.as_ref() {
            rows.push(json!({
                "id": id,
                "name": name,
                "usage": usage_records::compact_for_snapshot(usage),
                "error": Value::Null,
                "at": record.last_attempt_at,
                "lastSuccessAt": record.last_success_at,
                "requestId": record.query_request_id,
                "stale": !record.query_config.is_empty() && account.get("usageConfigKey").and_then(Value::as_str) != Some(record.query_config.as_str()),
            }));
        }
    }
    // Token 限制器读数：按账号投影内存事实表（没有配 Token 规则的账号不出现，
    // 前端按「没配规则」处理）。前端 20 秒轮询这份快照，读数的时效上限即轮询间隔
    let now = logging::now_ms();
    let facts = limiter::token_facts();
    let mut token_usage = serde_json::Map::new();
    for account in &cached.public_accounts {
        let entries = limiter::token_usage_rows(account, &facts, now);
        if entries.is_empty() {
            continue;
        }
        if let Some(id) = account.get("id").and_then(Value::as_str) {
            token_usage.insert(id.to_string(), Value::Array(entries));
        }
    }
    let source_facts = limiter::sources::facts();
    let counts = limiter::counter::facts();
    let mut limiter_states = serde_json::Map::new();
    let mut quota_sources = serde_json::Map::new();
    let mut limiter_models = serde_json::Map::new();
    for account in &cached.public_accounts {
        let Some(id) = account.get("id").and_then(Value::as_str) else { continue };
        let provider = crate::server::core::routing::provider_of(account);
        quota_sources.insert(id.to_string(), limiter::sources::rows_for(account, &source_facts));
        limiter_states.insert(id.to_string(), limiter::types::json_of(&limiter::evaluate::states(account, &source_facts, &counts, now)));
        limiter_models.entry(provider.to_string()).or_insert_with(|| Value::Array(limiter::sources::account_models(provider)));
    }
    let visible_accounts: Vec<Value> = cached.public_accounts.iter()
        .filter(|account| crate::server::core::account_store::store_view::account_visible(
            crate::server::core::routing::provider_of(account),
        ))
        .map(|account| account.as_ref().clone())
        .collect();
    let mut payload = json!({
        "at": at,
        "queries": queries,
        "skipped": 0,
        "tokenAt": now,
        "tokenUsage": token_usage,
        "dailyBurn": crate::server::core::daily_credit_burn::snapshot_all(now),
        "dailyBurnRev": crate::server::core::daily_credit_burn::revision(),
        "limiterStates": limiter_states,
        "quotaSources": quota_sources,
        "limiterModels": limiter_models,
        "sorting": crate::server::core::account_order::sorting(
            &visible_accounts, now,
        ),
        "resultsRev": results_rev,
    });
    if results_unchanged {
        payload["resultsUnchanged"] = Value::Bool(true);
    } else {
        payload["results"] = Value::Array(rows);
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Db;
    use crate::server::errors::GatewayError;
    use tempfile::TempDir;

    /// `sweep_due` 已经拿了一份全量账号快照，`resolve_batch_targets` 却又整表读一遍
    /// —— 每 10 秒把全量 `accounts.data` 读盘 + 解密 + 解析两遍。
    /// `resolve_batch_targets_from` 必须与走 store 的那条**逐项等价**，
    /// 否则两条路径口径漂移，「跳过了几个账号」这类读数就对不上了。
    #[test]
    fn resolve_from_snapshot_matches_the_store_reading_path() {
        let directory = TempDir::new().expect("临时目录");
        let db = Db::open(&directory.path().join("agent2api.db")).expect("打开库失败");
        let store = AccountStore::with_db(Some(db.clone()));
        for (id, provider) in [("a1", "codearts"), ("a2", "trae"), ("a3", "workbuddy")] {
            seed_account(&db, id, provider);
        }
        // 一个不可用账号：应计入 skipped 而不是目标集合
        db.with(|conn| {
            conn.execute(
                "INSERT INTO accounts(id, provider, priority, enabled, added_at, data)
                 VALUES('a4', 'trae', 1, 1, 1, ?1)",
                rusqlite::params![json!({
                    "id": "a4", "provider": "trae", "name": "broken",
                    "refreshToken": "", "enabled": true, "available": false, "priority": 1
                }).to_string()],
            )
        })
        .expect("db open")
        .expect("insert account");

        let snapshot = store
            .list_accounts()
            .get("accounts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        for provider in [None, Some("trae")] {
            let (from_store, skipped_store) =
                resolve_batch_targets(&store, provider, None).expect("store 路径应成功");
            let (from_snapshot, skipped_snapshot) =
                resolve_batch_targets_from(snapshot.clone(), provider, None).expect("快照路径应成功");
            assert_eq!(skipped_store, skipped_snapshot, "provider={provider:?} 的 skipped 应一致");
            let ids = |accounts: &[Value]| {
                let mut ids: Vec<String> = accounts
                    .iter()
                    .filter_map(|account| account.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                ids.sort();
                ids
            };
            assert_eq!(ids(&from_store), ids(&from_snapshot), "provider={provider:?} 的目标集合应一致");
        }

        // 指定 id 的路径同样要等价
        let (from_store, _) = resolve_batch_targets(&store, None, Some("a2")).expect("store 路径应成功");
        let (from_snapshot, _) = resolve_batch_targets_from(snapshot.clone(), None, Some("a2")).expect("快照路径应成功");
        assert_eq!(from_store.len(), 1);
        assert_eq!(from_snapshot.len(), 1);
        assert_eq!(from_snapshot[0].get("id").and_then(Value::as_str), Some("a2"));

        // 不存在的 id 两条路径都要报 404
        assert_eq!(resolve_batch_targets(&store, None, Some("nope")).unwrap_err().status_code, 404);
        assert_eq!(resolve_batch_targets_from(snapshot.clone(), None, Some("nope")).unwrap_err().status_code, 404);
    }

    #[test]
    fn owned_snapshot_preserves_filters_and_moves_payload() {
        let accounts = vec![
            json!({"id":"a", "provider":"workbuddy", "available":true, "large":"x".repeat(65536)}),
            json!({"id":"b", "provider":"workbuddy", "available":false}),
            json!({"id":"c", "provider":"trae", "available":true}),
        ];
        let addr = accounts[0]["large"].as_str().unwrap().as_ptr();
        let mut snapshot = json!({"accounts": []});
        snapshot["accounts"] = Value::Array(accounts);
        let (targets, skipped) = resolve_batch_targets_from(take_accounts(snapshot), Some("workbuddy"), None).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0]["id"], "a");
        // 字符串分配原址证明两段快照提取/过滤均移动对象而非深复制。
        assert_eq!(targets[0]["large"].as_str().unwrap().as_ptr(), addr);
    }

    fn seed_account(db: &Db, id: &str, provider: &str) {
        let data = json!({
            "id": id,
            "provider": provider,
            "name": "user@gmail.com",
            "email": "user@gmail.com",
            "refreshToken": "1//refresh",
            "needsRelogin": true,
            "needsReloginReason": "Antigravity 登录凭证已失效或过期，请重新登录授权",
            "enabled": true,
            "priority": 1
        });
        db.with(|conn| {
            conn.execute(
                "INSERT INTO accounts(id, provider, priority, enabled, added_at, data)
                 VALUES(?1, ?2, 1, 1, 1, ?3)",
                rusqlite::params![id, provider, data.to_string()],
            )
        })
        .expect("db open")
        .expect("insert account");
    }

    #[test]
    fn clears_relogin_after_usage_proves_auth_alive_except_codearts_and_subscriptions() {
        let dir = TempDir::new().expect("temp dir");
        let db = Db::open(&dir.path().join("agent2api.db")).expect("temp db");
        seed_account(&db, "ag-1", "antigravity");
        seed_account(&db, "ca-1", "codearts");
        seed_account(&db, "cx-1", "codex-subscription");
        let store = AccountStore::with_db(Some(db));

        assert!(store.needs_relogin("ag-1"));
        clear_relogin_after_usage_auth_proven(&store, "antigravity", "ag-1", "余额查询成功");
        assert!(!store.needs_relogin("ag-1"));

        // CodeArts 与订阅制账号不受余额成功影响
        clear_relogin_after_usage_auth_proven(&store, "codearts", "ca-1", "余额查询成功");
        assert!(store.needs_relogin("ca-1"));
        clear_relogin_after_usage_auth_proven(&store, "codex-subscription", "cx-1", "余额查询成功");
        assert!(store.needs_relogin("cx-1"));

        let verify = GatewayError::with_status(403, "需要验证").with_code("usage_verification_required");
        let elig = GatewayError::with_status(403, "资格受限").with_code("antigravity_eligibility");
        let unauth = GatewayError::with_status(401, "未认证").with_code("antigravity_credentials");
        assert!(error_proves_auth_alive(&verify));
        assert!(error_proves_auth_alive(&elig));
        assert!(!error_proves_auth_alive(&unauth));
        assert!(no_usage_retry(Some("accio_auth")));
        assert!(no_usage_retry(Some("accio_refresh_unconfirmed")));
        assert!(no_usage_retry(Some("refresh_outcome_uncertain")));
        assert!(no_usage_retry(Some("refresh_result_unconfirmed")));
        assert!(no_usage_retry(Some("qoder_refresh_unconfirmed")));
        assert!(no_usage_retry(Some("raccoon_refresh_unconfirmed")));
        assert!(no_usage_retry(Some("refresh_token_expired")));
        assert!(no_usage_retry(Some("relogin_required")));
        assert!(!no_usage_retry(Some("accio_quota")));
    }

    struct MockUsageAdapter {
        query_err: GatewayError,
        refresh_err: GatewayError,
        refresh_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl crate::server::core::providers::adapter::ProviderAdapter for MockUsageAdapter {
        fn kind(&self) -> crate::server::core::providers::ProviderKind {
            crate::server::core::providers::ProviderKind::WorkBuddy
        }
        fn provider_id(&self) -> &'static str {
            "workbuddy"
        }
        fn supports_refresh(&self) -> bool {
            true
        }
        fn supports_usage(&self) -> bool {
            true
        }
        fn list_models(&self) -> Vec<Value> {
            Vec::new()
        }
        fn build_chat_request(
            &self,
            _: &Value,
            _: &Value,
            _: &axum::http::HeaderMap,
        ) -> Result<crate::server::core::providers::adapter::ChatRequestPlan, GatewayError> {
            panic!("not used")
        }
        fn ensure_access_token<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
        fn refresh_access_token<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, GatewayError>> + Send + 'a>> {
            let err = self.refresh_err.clone();
            let calls = std::sync::Arc::clone(&self.refresh_calls);
            Box::pin(async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(err)
            })
        }
        fn query_usage<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, GatewayError>> + Send + 'a>> {
            let err = self.query_err.clone();
            Box::pin(async move { Err(err) })
        }
        fn refresh_models<'a>(
            &'a self,
            _: &'a AccountStore,
            _: &'a str,
            _: bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::server::core::providers::adapter::ModelRefreshOutcome> + Send + 'a>> {
            panic!("not used")
        }
        fn classify_error(&self, status: u16, _: &Value) -> crate::server::core::providers::adapter::UpstreamErrorClass {
            crate::server::core::providers::adapter::UpstreamErrorClass::Fatal {
                status,
                message: String::new(),
                upstream_code: None,
            }
        }
        fn is_error_response(&self, status: u16, _: &axum::http::HeaderMap) -> bool {
            !(200..300).contains(&status)
        }
    }

    fn seed_healthy_workbuddy(db: &Db, id: &str) {
        let data = json!({
            "id": id,
            "provider": "workbuddy",
            "name": "wb-user",
            "refreshToken": "rt-1",
            "enabled": true,
            "priority": 1
        });
        db.with(|conn| {
            conn.execute(
                "INSERT INTO accounts(id, provider, priority, enabled, added_at, data)
                 VALUES(?1, 'workbuddy', 1, 1, 1, ?2)",
                rusqlite::params![id, data.to_string()],
            )
        })
        .expect("db open")
        .expect("insert account");
    }

    #[tokio::test]
    async fn query_usage_marks_relogin_immediately_without_redundant_refresh() {
        let dir = TempDir::new().expect("temp dir");
        let db = Db::open(&dir.path().join("agent2api.db")).expect("temp db");
        seed_healthy_workbuddy(&db, "wb-direct");
        seed_healthy_workbuddy(&db, "wb-refresh-revoked");
        seed_healthy_workbuddy(&db, "wb-refresh-transient");
        let store = AccountStore::with_db(Some(db));

        // 1. query_usage 内部懒续期直接返回 refresh_token_expired：立即标 needsRelogin，不再多调一次 refresh_access_token
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let adapter = MockUsageAdapter {
            query_err: GatewayError::with_status(401, "refresh token revoked")
                .with_code("refresh_token_expired"),
            refresh_err: GatewayError::with_status(500, "should not be called"),
            refresh_calls: std::sync::Arc::clone(&calls),
        };
        let mut refresh_available = true;
        let res = query_usage_with_adapter(&store, &adapter, "workbuddy", "wb-direct", &mut refresh_available).await;
        assert!(res.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(store.needs_relogin("wb-direct"));

        // 2. 普通 401 -> 调 refresh_access_token 一次返回 refresh_token_expired：标 needsRelogin
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let adapter = MockUsageAdapter {
            query_err: GatewayError::with_status(401, "WorkBuddy未返回合法JSON"),
            refresh_err: GatewayError::with_status(401, "12153: invalid_grant: refresh token revoked")
                .with_code("refresh_token_expired"),
            refresh_calls: std::sync::Arc::clone(&calls),
        };
        let mut refresh_available = true;
        let res = query_usage_with_adapter(&store, &adapter, "workbuddy", "wb-refresh-revoked", &mut refresh_available).await;
        assert!(res.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(store.needs_relogin("wb-refresh-revoked"));

        // 3. 普通 401 -> 调 refresh_access_token 返回普通 workbuddy_upstream（偶发 12153）：不误标 needsRelogin
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let adapter = MockUsageAdapter {
            query_err: GatewayError::with_status(401, "WorkBuddy未返回合法JSON"),
            refresh_err: GatewayError::with_status(401, "12153: upstream timeout")
                .with_code("workbuddy_upstream"),
            refresh_calls: std::sync::Arc::clone(&calls),
        };
        let mut refresh_available = true;
        let res = query_usage_with_adapter(&store, &adapter, "workbuddy", "wb-refresh-transient", &mut refresh_available).await;
        assert!(res.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!store.needs_relogin("wb-refresh-transient"));
    }
}

