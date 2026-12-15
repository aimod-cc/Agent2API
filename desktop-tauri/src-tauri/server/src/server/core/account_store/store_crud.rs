//! 账号增删改查（从 store.rs 拆出，单文件行数约定）。
//!
//! 覆盖 Node 版 workbuddy-account-store.mjs 的写入侧全集：
//!   addAccount / removeAccount / promoteToFront / updateAccount(applyAccountPatch)
//!   / moveAccount / batchUpdate / batchRemove
//!
//! 三条不变量在这里落地，改代码前务必读 `super::mod` 的头部说明：
//!   1. **优先级全局唯一**（所有提供商共用一条队列）：写入侧遇到冲突一律 409，
//!      由用户显式选一个空闲值；冲突判定与号段分配都在全部账号上算
//!      （改造后各由一次投影列查询完成：`sql::priority_holder` /
//!      `sql::priorities_except`），整队重编号见 `renumber_consecutively`；
//!   2. **未知字段全量保留**：记录是 JSON 对象（`StoredAccount`），只改自己要改的键；
//!   3. **持锁期间不做网络请求**：本文件全是数据库读写，没有任何 await。
//!
//! ── 写入粒度：单条操作只碰一行（本切片的改造）────────────────
//! 改造前每条路径都是「load 全量 → 改内存里那一份 → save 全量」。现在的分布是：
//!   - 读：`record_by_id` / `records_for_provider` 按需取（不再全表解析）；
//!   - 判重与号段：`priority_holder` / `priorities_except`
//!     直接在投影列上查（不再把全部记录的 JSON 全解析出来数一遍）；
//!   - 写：`sql::put` / `sql::update_in_place` / `sql::delete` 单行落地。
//!
//! **两条例外**（都要整队或全局排序，见各自函数的说明）：
//!   - `promote_to_front`：置顶后其余账号必须整体让位，读全量算一遍新编号；
//!   - `move_account`：相邻位可能是**另一家**的账号（全局一条队列），
//!     必须按全局优先级序把它找出来。
//! 两者的**读**是全量（语义要求），但**写**仍只落真正变了的那一两行
//! （`move_account` 两次 UPDATE 在一个事务里；`promote_to_front` 经 `save`，
//! 而 `save` 是按差异写的，编号没变的行一条 UPDATE 都不发）。
//!
//! 新增账号的 `provider` 字段一律写默认 provider（`DEFAULT_PROVIDER_ID`）：
//! 本函数只服务 **workbuddy 那一条添加路径**（其余各家的添加入口在
//! `raccoon_accounts.rs`，以及 catpaw / autoclaw / cline / qoder 模块），且
//! **不读取 payload 里的 provider** —— 免得前端误传一个未知 provider 就把
//! 账号写进没人认的组里。分派发生在 `api::accounts::add_account`：
//! 先按注册表把 payload 的 provider 换算成 kind，再穷举分到各家的入口。

use serde_json::{json, Map, Value};

use crate::server::core::account_store::priority::{
    grouped_queue_order, next_free_priority, normalize_priority, renumber_consecutively,
    QueueEntry, DEFAULT_PRIORITY,
};
use crate::server::core::account_store::sql;
use crate::server::core::account_store::state::{mark_name_custom, StoredAccount};
use crate::server::core::account_store::store_view::Visibility;
use crate::server::core::account_store::store::{AccountStore, AccountStoreError};
use crate::server::core::account_store::store_util::{
    js_string, number_or, object_or_empty, optional_text, pick_token, token_tail_of,
    truncate_chars, value_or, value_or_nullish,
};
use crate::server::core::account_store::MAX_TOKEN_LENGTH;
use crate::server::core::endpoints::resolve_edition;
use crate::server::core::limiter;
use crate::server::core::providers::DEFAULT_PROVIDER_ID;
use crate::server::core::proxies::describe_account_proxy;
use crate::server::logging;

/// 单账号并发上限的封顶值（0 = 不限）。界面输入框用的是同一个数
/// （ui-islands 的 `CONC_MAX`）；两处要对得上，否则会「界面让填、接口回 400」。
pub(crate) const MAX_CONCURRENT_LIMIT: u64 = 999;

/// 单账号每分钟最大请求数（RPM）封顶值（0 = 不限）。
pub(crate) const MAX_RPM_LIMIT: u64 = 100_000;

/// 触发本地 RPM 限速后的默认最大排队等待秒数（0 = 不等待直接拒绝）。
pub(crate) const DEFAULT_RPM_WAIT_SECONDS: u64 = 60;

/// 触发本地 RPM 限速后的最大排队等待上限（秒）。
pub(crate) const MAX_RPM_WAIT_SECONDS: u64 = 300;

/// 归一 `maxConcurrent` 补丁值：必须是**非负整数**（`as_u64` 对浮点 / 负数 /
/// 字符串一律返回 None）、封顶 [`MAX_CONCURRENT_LIMIT`]。
///
/// 单账号（`apply_patch`）与批量（`batch_update`）共用这一份：批量入口若各自
/// 再写一遍校验，迟早漂成「设置弹窗按 999 挡、批量入口放进一个 5000」。
pub(crate) fn normalize_max_concurrent(value: &Value) -> Result<u64, AccountStoreError> {
    match value.as_u64() {
        Some(number) if number <= MAX_CONCURRENT_LIMIT => Ok(number),
        // 只有超限才走到这两条；文案说清范围，省得用户对着「非负整数」猜上限
        Some(_) => Err(AccountStoreError::bad_request(
            "并发上限必须是不大于 999 的非负整数",
        )),
        None => Err(AccountStoreError::bad_request("并发上限必须是非负整数")),
    }
}

/// 归一 `maxRpm` 补丁值：0 = 不限，上限 [`MAX_RPM_LIMIT`]。
pub(crate) fn normalize_max_rpm(value: &Value) -> Result<u64, AccountStoreError> {
    match value.as_u64() {
        Some(number) if number <= MAX_RPM_LIMIT => Ok(number),
        Some(_) => Err(AccountStoreError::bad_request(
            "请求速率上限必须是不大于 100000 的非负整数",
        )),
        None => Err(AccountStoreError::bad_request("请求速率上限必须是非负整数")),
    }
}

/// 归一 `rpmWaitSeconds` 补丁值：0 = 不等待，上限 [`MAX_RPM_WAIT_SECONDS`] 秒。
pub(crate) fn normalize_rpm_wait_seconds(value: &Value) -> Result<u64, AccountStoreError> {
    match value.as_u64() {
        Some(number) if number <= MAX_RPM_WAIT_SECONDS => Ok(number),
        Some(_) => Err(AccountStoreError::bad_request(
            "超速最长等待必须在 0~300 秒之间",
        )),
        None => Err(AccountStoreError::bad_request("超速最长等待必须是非负整数")),
    }
}

/// 归一 `codexServiceTier` 补丁值：空串/null = 跟随默认，其余支持 default / priority / ultrafast。
pub(crate) fn normalize_codex_service_tier(value: &Value) -> Result<&'static str, AccountStoreError> {
    if value.is_null() {
        return Ok("");
    }
    let Some(raw) = value.as_str() else {
        return Err(AccountStoreError::bad_request("Codex 推理速度档位必须是字符串或 null"));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("follow") || trimmed.eq_ignore_ascii_case("inherit") {
        return Ok("");
    }
    match crate::server::core::service_tier::normalize(trimmed) {
        Some(tier @ ("default" | "priority" | "ultrafast")) => Ok(tier),
        _ => Err(AccountStoreError::bad_request(
            "Codex 推理速度档位仅支持跟随默认、标准（default）、快速（priority）或超高速（ultrafast）",
        )),
    }
}

impl AccountStore {
    // ─── CRUD ────────────────────────────────────────────────

    /// 添加/更新账号（对照 Node 版 `addAccount`）。
    ///
    /// 接受 session 形态（auth + account）或裸凭证形态（accessToken/refreshToken，
    /// 可含 uid/nickname/expiresAt/domain）。edition 决定端点/prefixPath/platform
    /// 默认值；显式传入的 endpoint/prefixPath/platform 优先。
    /// 新账号的优先级取「现有最大值 + 1」即排在队尾，不会抢占当前账号。
    ///
    /// ── `provider` 是**归属**，不是可选项（2026-10 WorkBuddy 拆家）──────
    /// 本函数服务 workbuddy 系的两家（`workbuddy` 国内版 / `workbuddy-intl`
    /// 国际版），归属由调用方给出：登录链路按用户选的地区、手动添加按请求体里的
    /// provider。**更新既有记录时沿用记录自己的归属**（改了会等于把账号搬家，
    /// 那不是这个接口的语义）；新建时才用传入值，缺省仍是 `workbuddy`
    /// （历史契约：老客户端不带 provider 字段）。
    ///
    /// `provider` 只接受 workbuddy 系的两个 id（本函数的凭证形态是这一家的：
    /// `uid` + accessToken/refreshToken + edition）。别家的添加路径各有各的
    /// 落账号函数（`add_raccoon_account` / `add_autoclaw_account` / …）。
    pub fn add_account(
        &self,
        payload: &Value,
        name: Option<&str>,
        provider: Option<&str>,
    ) -> Result<Value, AccountStoreError> {
        let requested_provider = provider
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_PROVIDER_ID);
        let Some(payload_object) = payload.as_object() else {
            return Err(AccountStoreError::bad_request("账号内容必须是 JSON 对象"));
        };
        let auth = object_or_empty(payload_object.get("auth"));
        let account = object_or_empty(payload_object.get("account"));

        // 嵌套形（官方客户端凭证文件 / wb2api 导出）优先读 `auth` 对象；里面没有
        // 再回退顶层键 —— wb2api 的手写扁平形（`{"accessToken":…,"refreshToken":…}`）
        // 没有 `auth` 壳，以前在这里被误判成「缺少 accessToken」。
        let access_token = {
            let nested = pick_token(&auth, &["accessToken", "token", "access_token"]);
            if nested.is_empty() {
                pick_token(payload_object, &["accessToken", "token", "access_token"])
            } else {
                nested
            }
        };
        let refresh_token = {
            let nested = pick_token(&auth, &["refreshToken", "refresh_token"]);
            if nested.is_empty() {
                pick_token(payload_object, &["refreshToken", "refresh_token"])
            } else {
                nested
            }
        };
        if access_token.is_empty() {
            return Err(AccountStoreError::bad_request("缺少 accessToken"));
        }
        if access_token.chars().count() > MAX_TOKEN_LENGTH
            || refresh_token.chars().count() > MAX_TOKEN_LENGTH
        {
            return Err(AccountStoreError::bad_request("token 过长"));
        }
        let uid = {
            let candidate = value_or(
                account.get("uid").or_else(|| payload_object.get("uid")),
                Value::String(String::new()),
            );
            js_string(&candidate).trim().to_string()
        };
        if uid.is_empty() {
            return Err(AccountStoreError::bad_request("缺少 uid（无法标识账号）"));
        }

        let _guard = self.guard();
        let id = format!("user-{uid}");
        // 只读这一行（不再读全量）：既有记录是「更新」还是「新建」全靠它分支
        let existing = self.record_by_id(&_guard, &id);
        // ── 撞 id 保护（Agent2API W3-T4）────────────────────────────
        // 小浣熊账号的 id 也是 `user-<数字>` 形态（`add_raccoon_account` 与
        // 旧数据导入都这么生成），而它的 userId 可能正好与某个 workbuddy 账号的
        // uid 相同（两家 id 空间独立）。若这里沿用既有记录，这条 workbuddy 会话
        // 就会把**小浣熊账号**整条覆写成 workbuddy 记录 —— 账号与凭证一起丢。
        // 因此撞到一个**别的 provider** 的 id 时直接报错，让用户先处理那条记录。
        //
        // WorkBuddy 拆家（2026-10）后判据从「必须等于 workbuddy」变成
        // 「必须等于**本次要写的那一家**」：国内版与国际版是两家，同一个 uid
        // 落在两家是两条独立记录（`user-<uid>` 的主键冲突因此在这里被拦下 ——
        // 而 WorkBuddy 的 uid 是上游 uuid，实际不会撞）。
        if let Some(existing) = existing.as_ref() {
            let existing_provider = existing.provider();
            if existing_provider != requested_provider {
                return Err(AccountStoreError::bad_request(format!(
                    "账号 id「{id}」已被{}账号占用，无法用同一 uid 添加{}账号（请先处理那个账号）",
                    crate::server::core::providers::label_of(&existing_provider),
                    crate::server::core::providers::label_of(requested_provider)
                )));
            }
        }
        // 本账号所属 provider：更新既有记录时**沿用原值**（改归属等于把账号
        // 搬家，那不是本接口的语义），新建时用调用方给的那一家（缺省 workbuddy，
        // 历史契约：老客户端不带 provider 字段）。
        // 注：provider 字段缺失的历史记录由 `StoredAccount::provider()` 兜底成
        // workbuddy，所以这里不会读到空串。
        // 小浣熊的添加路径在 `raccoon_accounts::add_raccoon_account`（键名与
        // 校验都不同），本函数只服务 workbuddy 系；撞 id 的反向情况（先有
        // workbuddy 账号、再添加同 userId 的小浣熊账号）由那条路径的
        // 「保留既有未知字段」策略兜住：它不会把 workbuddy 记录改写成 raccoon。
        let provider = existing
            .as_ref()
            .map(|record| record.provider().to_string())
            .unwrap_or_else(|| requested_provider.to_string());

        // 代理/优先级校验放在写盘前：非法输入直接报错，不留下半成品记录
        let resolved_proxy = if payload_object.contains_key("proxy") {
            crate::server::core::proxies::normalize_account_proxy(
                payload_object.get("proxy").unwrap_or(&Value::Null),
            )
            .map_err(|error| AccountStoreError::new(error.message, error.status_code))?
            .unwrap_or(Value::Null)
        } else {
            existing
                .as_ref()
                .map(|record| value_or_nullish(record.get("proxy"), Value::Null))
                .unwrap_or(Value::Null)
        };
        // ── 版本（edition）缺省按**归属**推（2026-10 拆家）──────────
        // 显式给了就用它（手动添加的「账号版本」下拉、登录会话里带的 context），
        // 既有记录没给就沿用记录自己的。都没有时按本账号要落的那一家推：
        // `workbuddy-intl` → 国际版，其余 → 国内版（历史默认）。
        // 这一步不能省：给国际版账号落一个国内版的端点/prefixPath/platform，
        // 等于拿国际版凭证去打国内站，必然 401，而症状是「刚加的账号不能用」。
        let edition = {
            let explicit = payload_object
                .get("edition")
                .filter(|value| !value.is_null())
                .map(js_string)
                .or_else(|| existing.as_ref().and_then(StoredAccount::edition));
            match explicit {
                Some(value) => resolve_edition(Some(value.as_str())),
                None => crate::server::core::providers::workbuddy::Region::from_provider_id(
                    requested_provider,
                )
                .map(|region| region.edition())
                .unwrap_or_else(|| resolve_edition(None)),
            }
        };
        // 新账号默认排在末尾，避免凭空插队改变现有转发顺序；显式指定则校验唯一。
        // 号段与冲突看全部账号（全局一条队列，见模块头）——两者都只在投影列
        // `priority` 上做，不解析任何记录的 JSON：
        //   号段取 `priorities_except(&id)`（旧实现的 `others` 的优先级），
        //   冲突判定走 `priority_holder`（一条 SQL 换掉「读全量 + 内存里 find」）。
        let existing_priority = existing.as_ref().map(StoredAccount::priority);
        let priority = match payload_object.get("priority") {
            Some(value) => normalize_priority(
                Some(value),
                existing_priority.unwrap_or(DEFAULT_PRIORITY),
            ),
            None => match existing_priority {
                Some(value) => value,
                None => {
                    let used = self.with_conn(&_guard, |conn| sql::priorities_except(conn, &id))?;
                    next_free_priority(&used)
                }
            },
        };
        if let Some(holder_name) = self.with_conn(&_guard, |conn| {
            sql::priority_holder(conn, priority, &id)
        })? {
            return Err(AccountStoreError::new(
                format!(
                    "优先级 {priority} 已被账号「{holder_name}」占用，请换一个\
                     （优先级全局唯一）"
                ),
                409,
            ));
        }

        let mut record = Map::new();
        record.insert("id".to_string(), Value::String(id.clone()));
        // provider 是**已知字段**：写回时必须带上（不变量「未知字段全量保留」
        // 的同类要求 —— 已知字段同样不能在重建记录时丢掉）
        record.insert("provider".to_string(), Value::String(provider.clone()));
        // 备注名：显式传入优先，其次账号昵称、原有备注名，最后按 uid 生成
        let explicit_name = name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| truncate_chars(value, 100))
            .filter(|value| !value.is_empty());
        let explicit = explicit_name.is_some();
        let record_name = explicit_name
            .or_else(|| optional_text(account.get("nickname")))
            .or_else(|| optional_text(payload_object.get("nickname")))
            .or_else(|| existing.as_ref().and_then(|item| optional_text(item.get("name"))))
            .unwrap_or_else(|| format!("账号 {}", truncate_chars(&uid, 8)));
        record.insert("name".to_string(), Value::String(record_name.clone()));
        mark_name_custom(&mut record, explicit, existing.as_ref());
        record.insert(
            "uid".to_string(),
            Value::String(uid.clone()),
        );
        record.insert(
            "nickname".to_string(),
            Value::String(
                optional_text(account.get("nickname"))
                    .or_else(|| optional_text(payload_object.get("nickname")))
                    .or_else(|| existing.as_ref().map(StoredAccount::nickname))
                    .unwrap_or_default(),
            ),
        );
        record.insert(
            "type".to_string(),
            Value::String(
                optional_text(account.get("type"))
                    .or_else(|| optional_text(payload_object.get("type")))
                    .or_else(|| existing.as_ref().map(StoredAccount::account_type))
                    .unwrap_or_else(|| "personal".to_string()),
            ),
        );
        for (key, from_account, from_payload) in [
            ("enterpriseId", "enterpriseId", "enterpriseId"),
            ("enterpriseName", "enterpriseName", "enterpriseName"),
        ] {
            let value = optional_text(account.get(from_account))
                .or_else(|| optional_text(payload_object.get(from_payload)))
                .or_else(|| {
                    existing
                        .as_ref()
                        .and_then(|item| optional_text(item.get(key)))
                })
                .unwrap_or_default();
            record.insert(key.to_string(), Value::String(value));
        }
        record.insert("accessToken".to_string(), Value::String(access_token.clone()));
        record.insert(
            "refreshToken".to_string(),
            Value::String(if refresh_token.is_empty() {
                existing
                    .as_ref()
                    .map(StoredAccount::refresh_token)
                    .unwrap_or_default()
            } else {
                refresh_token
            }),
        );
        record.insert(
            "tokenTail".to_string(),
            Value::String(token_tail_of(&access_token)),
        );
        record.insert(
            "expiresAt".to_string(),
            number_or(
                auth.get("expiresAt").or_else(|| payload_object.get("expiresAt")),
                existing
                    .as_ref()
                    .and_then(StoredAccount::expires_at)
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            ),
        );
        record.insert(
            "refreshExpiresAt".to_string(),
            number_or(
                auth
                    .get("refreshExpiresAt")
                    .or_else(|| payload_object.get("refreshExpiresAt")),
                existing
                    .as_ref()
                    .and_then(StoredAccount::refresh_expires_at)
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            ),
        );
        record.insert(
            "domain".to_string(),
            Value::String(
                optional_text(auth.get("domain"))
                    .or_else(|| existing.as_ref().map(StoredAccount::domain))
                    .unwrap_or_default(),
            ),
        );
        record.insert("edition".to_string(), Value::String(edition.id.to_string()));
        // 先取出既有记录的这三个字段：payload 里没给就沿用原来的（Node 用 `??`，
        // 所以空串是有效值、只有 null/缺失才回落版本的默认值）
        let existing_prefix = existing.as_ref().and_then(|item| item.get("prefixPath")).cloned();
        let existing_endpoint = existing.as_ref().and_then(|item| item.get("endpoint")).cloned();
        let existing_platform = existing.as_ref().and_then(|item| item.get("platform")).cloned();
        record.insert(
            "prefixPath".to_string(),
            value_or_nullish(
                payload_object.get("prefixPath").or(existing_prefix.as_ref()),
                Value::String(String::new()),
            ),
        );
        record.insert(
            "endpoint".to_string(),
            value_or_nullish(
                payload_object.get("endpoint").or(existing_endpoint.as_ref()),
                Value::String(String::new()),
            ),
        );
        record.insert(
            "platform".to_string(),
            value_or_nullish(
                payload_object.get("platform").or(existing_platform.as_ref()),
                Value::String(String::new()),
            ),
        );
        record.insert("priority".to_string(), Value::from(priority));
        let enabled = match payload_object.get("enabled") {
            Some(value) => !matches!(value, Value::Bool(false)),
            None => existing
                .as_ref()
                .map(StoredAccount::enabled)
                .unwrap_or_else(|| !crate::server::config::new_accounts_disabled_by_default()),
        };
        record.insert("enabled".to_string(), Value::Bool(enabled));
        record.insert("proxy".to_string(), resolved_proxy);
        let added_at = existing
            .as_ref()
            .map(StoredAccount::added_at)
            .filter(|value| *value != 0)
            .unwrap_or_else(logging::now_ms);
        record.insert("addedAt".to_string(), Value::from(added_at));
        record.insert("updatedAt".to_string(), Value::from(logging::now_ms()));

        let saved = StoredAccount::from_map(record);
        // 单行落地：`put` 是 DELETE + INSERT，于是「更新既有记录时它在列表里
        // 往后挪」这个旧行为（`retain` + `push`）原样保留（见 `sql::put`）。
        self.with_conn(&_guard, |conn| sql::put(conn, &saved))?;
        logging::log_with_level(
            "[Accounts]",
            &format!(
                "✅ 账号已保存: {}（{}…，{}，优先级 {}）",
                record_name,
                truncate_chars(&uid, 8),
                edition.label,
                priority
            ),
            "info",
        );
        Ok(self.public_account(&saved))
    }

    /// 该账号是否受保护、不可删除。返回 `Some(原因)` 表示应当拒绝删除。
    ///
    /// ── 现在**不保护任何账号**（函数本身刻意保留）────────────────
    /// 三家（小浣熊 / CatPaw / AutoClaw）的桌面端实时登录态账号曾在这里被拒绝
    /// 删除，**现已全部允许**。理由对三家是同一个：桌面端账号是「导入桌面端
    /// 登录态」这个动作建出来的**一条账号记录**，记录里不落 token、每次转发
    /// 实时读客户端的登录态文件。它的语义是「我要用这个客户端当前的登录态」
    /// —— 用户完全可能想撤销这个选择。旧的「不可删除」把用户锁死：只给「禁用」
    /// 一条路，而禁用后这条记录仍然占着列表、占着优先级序号。
    ///
    /// 删除**只作用于这条记录**：客户端的登录态文件我们从写、也从不删，
    /// 所以删掉是安全且可逆的 —— 想再用，点一次「导入桌面端登录态」就能加回来。
    ///
    /// ── 为什么保留这个恒返回 None 的函数 ────────────────────────
    /// 调用方（`remove_account` / `batch_remove`）只问「能不能删」、不认识
    /// provider 分支，这是一条**明确的扩展点**：将来若真出现「不允许删」的账号
    /// （例如某种不可再生的凭证），判定加回这一处即可，调用方一行不用改。
    /// 原来它住在 `raccoon_accounts.rs`（那家最早引入桌面端账号）；文件收窄成
    /// 「公开形态投影」之后，这条与具体 provider 无关的判定按职责归这里。
    ///
    /// 形参 `_id`：本函数不再读它，留着真实参数名会有 unused 警告（调用方不受影响）。
    pub(crate) fn protected_from_removal(&self, _id: &str) -> Option<String> {
        None
    }

    /// 删除账号（不存在 → 404；受保护的账号 → 400）。
    ///
    /// ── 桌面端账号**可以**删除（W3-T4 曾禁止，后放开）─────────────
    /// 小浣熊 / CatPaw / AutoClaw 的桌面端账号是「桌面端登录态文件」的**镜像**
    /// （架构文档 §3.2 / §9 / §10），早期实现把它判为不可删。那个保护是过度
    /// 设计：删的是**这条账号记录**，我们从不写也不删客户端自己的登录态文件，
    /// 所以删除安全且可逆（再点一次「导入桌面端登录态」就能加回来），
    /// 而「不可删」把用户锁死了 —— 他只能禁用，禁用后记录仍占着列表与优先级
    /// 序号。现在三家都不再保护（判定出口 `protected_from_removal` 保留为
    /// 扩展点，当前恒返回 None）。
    ///
    /// ── 删除后必须作废该账号的 CatPaw 会话映射（W5-T-d4）───────
    /// `conversationId` 属于**上游账号上下文**：账号没了，它建立的会话再也不能
    /// 续接（续接会打到别人的会话或直接报错）。原项目在账号切换时整表清
    /// （`notifySwitch` → `clearClientToolSessions`），这里按账号精细作废。
    /// ── 删除必须留痕 ─────────────────────────────────────────
    /// 单账号删除曾是**唯一**不写日志的删除路径：批量删除有「🗑️ 批量删除」、
    /// 退出登录有「[Auth] 已清除当前登录态」，只有它删完什么都不说 —— 出事后
    /// 时间与来源都无从追溯（2026-09-28 的一次误删就是这样查不出痕迹的）。
    /// 文案与批量删除对齐，并带上 **id**：名字会改、也可能重名，id 才是能对上
    /// 请求与记录的那个键。
    ///
    /// provider 与备注名都要在**删除之前**取好：记录删掉之后回读只能得到 None。
    pub fn remove_account(&self, id: &str) -> Result<(), AccountStoreError> {
        if let Some(reason) = self.protected_from_removal(id) {
            return Err(AccountStoreError::new(reason, 400));
        }
        let _guard = self.guard();
        // provider 与备注名都要在**删除之前**取好（记录删掉之后回读只能得到 None）：
        // 前者给 `invalidate_catpaw_sessions`，后者给下面那条删除日志
        let record = self.record_by_id(&_guard, id);
        let provider = record
            .as_ref()
            .map(|record| record.provider())
            .unwrap_or_default();
        // 备注名为空时用 id 顶替：宁可日志难看，也不要写成「账号已删除: （user-…）」
        let name = record
            .as_ref()
            .map(|record| record.name())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| id.to_string());
        // 单行删除，`false` 表示本来就没有这一行 → 404（与旧实现数数组长度的
        // 判据等价：删之前找不到这个 id）
        let removed = self.with_conn(&_guard, |conn| sql::delete(conn, id))?;
        if !removed {
            return Err(AccountStoreError::not_found("账号不存在"));
        }
        // 落库之后立刻记一笔（与批量删除同一格式）
        logging::log_with_level(
            "[Accounts]",
            &format!("🗑️  账号已删除: {name}（{id}，{provider}）"),
            "info",
        );
        // 落库已完成，账号锁在这里放开：注册表作废是另一把锁的操作，
        // 两者不必（也不该）嵌套（见 `invalidate_catpaw_sessions` 的说明）
        drop(_guard);
        self.invalidate_catpaw_sessions(id, &provider);
        self.cleanup_deleted_accounts(&[id.to_string()]);
        Ok(())
    }

    /// 把账号移到全局队列第一位，其余账号的相对顺序保持不变。
    ///
    /// 置顶只调整优先级，不改变启用状态；禁用账号仍不参与转发。
    /// `currentAccountId` 保留「首个启用且有可用凭证的账号」的语义，
    /// 不一定指向本次置顶的账号。
    ///
    /// ── 为什么这一条必须读全量、写多行 ──────────────────────────
    /// 其余单条操作都只碰一两行，这一条不行：优先级唯一的前提下，把目标插到
    /// 队首后**其余账号必须整体让位**，否则会撞号（`renumber_consecutively`
    /// 给整队重新连续编号）。所以它按语义要求把全部账号读出来算一遍 ——
    /// 但**写**仍然只写真正变了的那些行：`save_state` 是按差异写的，
    /// 编号没变的账号一条 UPDATE 都不会发（例如 [0,1,2] 置顶末位时
    /// 2→0/0→1/1→2 三行都变，而 [0,5,9] 置顶末位时只有一行变）。
    pub fn promote_to_front(&self, id: &str) -> Result<Value, AccountStoreError> {
        let _guard = self.guard();
        let mut state = self.load(&_guard);
        if !state.accounts.iter().any(|item| item.id() == id) {
            return Err(AccountStoreError::not_found("账号不存在"));
        }

        // ── 「首选」在分组模式下的含义（2026-10 账号页分组化）──────────
        // 组顺位是主键：别的家的组排在前头时，本家账号再怎么调号也当不上第一名。
        // 所以置顶落成两步：**目标提到本组最前 + 本组整体提到最前** —— 这样它确实
        // 是全局队列第一个被尝试的账号，界面上的「第 1 顺位」也与事实一致。
        // 顺序从 `grouped_queue_order` 出发（而不是直接按优先级排），于是同家的
        // 账号在队列里继续连续，这条不变量不会被一次「设为首选」打破。
        let target_provider = state
            .accounts
            .iter()
            .find(|item| item.id() == id)
            .map(StoredAccount::provider)
            .unwrap_or_default();
        let providers: Vec<String> = state.accounts.iter().map(StoredAccount::provider).collect();
        let entries: Vec<QueueEntry<'_>> = state
            .accounts
            .iter()
            .enumerate()
            .map(|(index, record)| QueueEntry {
                id: record.id(),
                provider: &providers[index],
                priority: record.priority(),
                added_at: record.added_at(),
            })
            .collect();
        let current_order = grouped_queue_order(&entries);
        let mut mine: Vec<String> = Vec::new();
        let mut others: Vec<String> = Vec::new();
        for item_id in current_order.iter() {
            let same_provider = state
                .accounts
                .iter()
                .find(|item| item.id() == item_id.as_str())
                .map(|item| item.provider() == target_provider)
                .unwrap_or(false);
            if same_provider {
                mine.push(item_id.clone());
            } else {
                others.push(item_id.clone());
            }
        }
        mine.retain(|item_id| item_id != id);
        mine.insert(0, id.to_string());
        let next_order: Vec<String> = mine.into_iter().chain(others).collect();
        let mut changes: Vec<String> = Vec::new();

        if next_order != current_order {
            // 按新顺序排记录再整队连续编号（组内第一 + 本组第一，见上）
            let mut ordered: Vec<StoredAccount> = next_order
                .iter()
                .filter_map(|item_id| {
                    state
                        .accounts
                        .iter()
                        .find(|item| item.id() == item_id.as_str())
                        .cloned()
                })
                .collect();
            let mut numbering: Vec<(String, String, i64)> = ordered
                .iter()
                .map(|item| (item.id().to_string(), item.name(), item.priority()))
                .collect();
            let assignments = renumber_consecutively(&mut numbering);
            // 同上：只回写变化的账号（内置默认值等于自身时不产生字段）
            for assignment in &assignments {
                if let Some(record) = ordered.iter_mut().find(|item| item.id() == assignment.id) {
                    record.set_priority(assignment.to);
                }
            }
            changes.push(format!(
                "优先级 → {}（本组置顶 + 本组排到最前）",
                ordered.first().map(StoredAccount::priority).unwrap_or(DEFAULT_PRIORITY)
            ));
            if let Some(record) = ordered.iter_mut().find(|item| item.id() == id) {
                record.set_updated_at(logging::now_ms());
            }
            state.accounts = ordered;
        }
        if changes.is_empty() {
            return Ok(json!({
                "id": id,
                "changed": false,
                "reason": "已在队列第一位",
                "currentAccountId": Self::pick_current(&state.accounts)
                    .map(|record| Value::String(record.id().to_string()))
                    .unwrap_or(Value::Null),
                "list": self.snapshot(&state, Visibility::UserFacing),
            }));
        }

        let display_name = state
            .accounts
            .iter()
            .find(|item| item.id() == id)
            .map(StoredAccount::name)
            .unwrap_or_default();
        // 数组已按新顺序排好、号码也已写进记录（见上面那一支），交给保存层：
        // `save_state` 只对 data 真的变了的行发 UPDATE，于是「不重写没变的账号」
        // 这条收益在这里同样成立。物理行序（列表顺序）**不动** —— 界面与选路都
        // 自己按优先级排，没有消费方观察数组顺序（推演见 `sql.rs` 模块头「顺序」一节）。
        self.save(&state, &_guard)?;
        let current_id = Self::pick_current(&state.accounts).map(|record| record.id().to_string());
        logging::log_with_level(
            "[Accounts]",
            &format!("⬆️  账号已置顶: {display_name}（{}）", changes.join("，")),
            "info",
        );
        let mut result = json!({
            "id": id,
            "changed": true,
            "changes": changes,
            "currentAccountId": current_id,
        });
        if let Some(object) = result.as_object_mut() {
            object.insert("list".to_string(), self.snapshot(&state, Visibility::UserFacing));
        }
        Ok(result)
    }

    /// 修改账号的运营属性：备注名 / 优先级 / 启用状态 / 代理。
    ///
    /// 只处理显式传入的字段（patch 语义），未传字段保持不变。
    /// 返回 `(account, changes)`，changes 为字段变化列表（供日志与前端提示）。
    ///
    /// ── 返回的 `account` 用的是**改动前**的 updatedAt（易错点）──
    /// 改造前就是这么做的：`public_account` 在 `set_updated_at` **之前**取值，
    /// 所以响应里的 `updatedAt` 是旧值（下一次读列表才看到新的）。这里逐字保留
    /// —— 前端可能拿它做「这一条是不是刚改过」的判断，顺手「修正」会让响应
    /// 形状与 Node 版分叉。
    ///
    /// ── 禁用时作废 CatPaw 的会话映射（W5-T-d4）──────────────────
    /// 「禁用」的语义是「不再用它转发」。而注册表里属于它的 conversationId 是
    /// 上游账号上下文里的对象：继续留着，用户重新启用后那一轮的增量续接会
    /// 用一条可能早已过期的 conversation（上游 TTL / 账号侧状态都变过）。
    /// 因此禁用（`enabled` 变 false）与删除、重新导入一样要作废该账号的映射。
    /// 启用**不作废**（那会把用户刚恢复的账号的历史一起丢掉，而续接本身是安全的）。
    pub fn update_account(
        &self,
        id: &str,
        patch: &Value,
    ) -> Result<(Value, Vec<String>), AccountStoreError> {
        let patch = patch
            .as_object()
            .cloned()
            .ok_or_else(|| AccountStoreError::bad_request("请求内容必须是 JSON 对象"))?;
        let _guard = self.guard();
        // 只读目标那一行：apply_patch 只改这一条，优先级冲突另走一次投影列查询
        // （旧实现为此要把全部账号读进内存再 find 一遍）
        let mut record = self
            .record_by_id(&_guard, id)
            .ok_or_else(|| AccountStoreError::not_found("账号不存在"))?;
        let provider = record.provider();
        let was_enabled = record.enabled();
        let changes = Self::apply_patch(&mut record, &patch, |next| {
            self.with_conn(&_guard, |conn| sql::priority_holder(conn, next, id))
        })?;
        let account = self.public_account(&record);
        if changes.is_empty() {
            return Ok((account, changes));
        }
        let now_disabled = !record.enabled();
        let name = record.name();
        record.set_updated_at(logging::now_ms());
        // 原地更新（物理位置不动）：旧实现在下标上改字段，数组顺序本来就不变 ——
        // 界面上的行序是按优先级排的，不该因为一次「改备注名」而跳动
        self.with_conn(&_guard, |conn| sql::update_in_place(conn, &record))?;
        if patch.contains_key("proxy") || patch.contains_key("userAgent") || patch.contains_key("usageQuery") {
            crate::server::core::usage_query::jobs::invalidate_changed(id, &crate::server::core::usage_query::config::fingerprint(&record));
        }
        // 变更文案包含「失败重试 / 失败后换号」及用户输入的备注名，显式标 info，
        // 避免 infer_level 因「失败」二字把正常配置更新误判成 error。
        logging::log_with_level(
            "[Accounts]",
            &format!("✏️  账号已更新: {name}（{}）", changes.join("，")),
            "info",
        );
        let limiter_changed = patch.contains_key("limiterGroups") || patch.contains_key("limiters");
        if was_enabled && now_disabled || limiter_changed {
            drop(_guard);
            if was_enabled && now_disabled { self.invalidate_catpaw_sessions(id, &provider); }
            if limiter_changed { limiter::counter::refresh_account(&account); }
        }
        Ok((account, changes))
    }

    /// 新建账号表单可能附带的账号级设置字段（不参与提供商凭证归一化）。
    pub(crate) const INITIAL_SETTING_KEYS: [&'static str; 10] = [
        "enabled",
        "checkinEnabled",
        "allowRouteSkip",
        "maxConcurrent",
        "maxRpm",
        "rpmWaitSeconds",
        "codexServiceTier",
        "userAgent",
        "usageQuery",
        "limiterGroups",
    ];

    /// 从请求体剥离账号级设置键（供插件手动凭证归一化前清理未知字段）。
    pub(crate) fn strip_initial_settings_keys(fields: &mut Map<String, Value>) {
        for key in Self::INITIAL_SETTING_KEYS {
            fields.remove(key);
        }
    }

    /// 在创建提供商 / 写入账号前预先校验随表单提交的账号级设置，避免「账号建成功但设置非法」。
    pub(crate) fn validate_initial_settings_patch(
        provider: &str,
        payload: &Value,
    ) -> Result<(), AccountStoreError> {
        let Some(object) = payload.as_object() else {
            return Ok(());
        };
        if let Some(value) = object.get("enabled") {
            if !value.is_boolean() {
                return Err(AccountStoreError::bad_request("enabled 必须是布尔值"));
            }
        }
        if let Some(value) = object.get("checkinEnabled") {
            if !value.is_boolean() {
                return Err(AccountStoreError::bad_request("checkinEnabled 必须是布尔值"));
            }
        }
        if let Some(value) = object.get("allowRouteSkip") {
            if !value.is_boolean() {
                return Err(AccountStoreError::bad_request("allowRouteSkip 必须是布尔值"));
            }
        }
        if let Some(value) = object.get("maxConcurrent") {
            normalize_max_concurrent(value)?;
        }
        if let Some(value) = object.get("maxRpm") {
            normalize_max_rpm(value)?;
        }
        if let Some(value) = object.get("rpmWaitSeconds") {
            normalize_rpm_wait_seconds(value)?;
        }
        if let Some(value) = object.get("codexServiceTier") {
            normalize_codex_service_tier(value)?;
        }
        if let Some(value) = object.get("userAgent") {
            crate::server::core::user_agent::normalize_override(provider, value)?;
        }
        if let Some(value) = object.get("usageQuery") {
            Self::normalize_usage_query(value)?;
        }
        if let Some(value) = object.get("limiterGroups") {
            limiter::normalize_groups(value).map_err(AccountStoreError::bad_request)?;
        }
        Ok(())
    }

    /// 把新建账号随表单提交的账号级设置应用到刚创建的账号上，并与「账号设置」共用同一条校验与刷新语义。
    pub(crate) fn apply_initial_account_settings(
        &self,
        id: &str,
        payload: &Value,
        include_user_agent: bool,
    ) -> Result<Option<Value>, AccountStoreError> {
        if id.is_empty() {
            return Ok(None);
        }
        let Some(object) = payload.as_object() else {
            return Ok(None);
        };
        let mut patch = Map::new();
        for key in Self::INITIAL_SETTING_KEYS {
            if let Some(value) = object.get(key) {
                patch.insert(key.to_string(), value.clone());
            }
        }
        if !include_user_agent {
            patch.remove("userAgent");
        } else if patch
            .get("userAgent")
            .is_some_and(|value| value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()))
        {
            patch.remove("userAgent");
        }
        if patch.is_empty() {
            return Ok(None);
        }
        let usage_touched = patch.contains_key("usageQuery") || patch.contains_key("userAgent");
        let (account, _) = self.update_account(id, &Value::Object(patch))?;
        if usage_touched {
            crate::server::core::usage_query::refresh_configuration(self);
        }
        Ok(Some(account))
    }

    /// 把 patch 应用到**单条记录**（纯内存操作：不落库、不动记录之外的东西）。
    ///
    /// `update_account` 与 `batch_update` 共用这里，保证单账号与批量的语义完全
    /// 一致。非法取值按错误抛出，调用方决定是整体失败还是记入 failed。
    ///
    /// ── 签名里的 `find_holder` 是什么（本切片的改造）────────────
    /// 优先级冲突判定要「在**全部**账号里找有没有别人占着这个号」，而本函数
    /// 手里只有一条记录 —— 改造前它拿的是整份 `AccountState`，于是两个调用点
    /// 都必须先把全部账号读进内存。现在把那次查询做成回调：调用方给出「按候选
    /// 优先级找占位者名字」的实现（单条走一次 SQL，批量两条也各走一次），
    /// 冲突判定与 409 文案仍**只在本函数里写一遍**。
    ///
    /// 回调只在优先级**确实要变**时才被调用（值没变就不用查），因此「patch 只
    /// 改备注名」这类常见情况下一次多余查询都不会发。
    ///
    /// `pub(crate)`：批量操作在 `store_batch.rs`（同一 `impl` 的另一个分块），
    /// 私有方法对**兄弟模块**不可见 —— 拆分时把可见性放宽到这里。
    pub(crate) fn apply_patch(
        record: &mut StoredAccount,
        patch: &Map<String, Value>,
        find_holder: impl FnOnce(i64) -> Result<Option<String>, AccountStoreError>,
    ) -> Result<Vec<String>, AccountStoreError> {
        let mut changes = Vec::new();

        if let Some(value) = patch.get("name") {
            let next = match value {
                Value::String(text) => truncate_chars(text.trim(), 100),
                _ => String::new(),
            };
            let current = record.name();
            if next != current {
                if next.is_empty() {
                    return Err(AccountStoreError::bad_request("备注名不能为空"));
                }
                record.set("name", Value::String(next.clone()));
                // 用户**真正改到**备注名时打标（设置表单每次都会把 name 原样发回来，
                // 不能按「提交过」打，否则从未设备注的账号保存任意设置后也会被当成
                // 设过）。种子名与用户改的名在记录里无法区分，界面全靠这个标记区分
                // 「备注名赢过默认口径」还是「维持原行为」（见 displayNameOf）
                record.set("nameCustom", Value::Bool(true));
                changes.push(format!("备注名 → {next}"));
            }
        }

        if let Some(value) = patch.get("priority") {
            let current = record.priority();
            let next = normalize_priority(Some(value), current);
            if next != current {
                // 冲突看全部账号（优先级全局唯一，见模块头）。
                // 排除自己：改自己的优先级不该被自己的旧值挡住
                if let Some(holder_name) = find_holder(next)? {
                    return Err(AccountStoreError::new(
                        format!(
                            "优先级 {next} 已被账号「{holder_name}」占用，请换一个\
                             （优先级全局唯一）"
                        ),
                        409,
                    ));
                }
                record.set_priority(next);
                changes.push(format!("优先级 → {next}"));
            }
        }

        if let Some(value) = patch.get("enabled") {
            let next = !matches!(value, Value::Bool(false));
            let current = record.enabled();
            if next != current {
                record.set_enabled(next);
                if next && !record.get("upstreamCooldownUntil").and_then(Value::as_i64)
                    .is_some_and(|until| until > logging::now_ms()) {
                    record.remove("upstreamBlockedReason");
                }
                changes.push(if next { "已启用".to_string() } else { "已禁用".to_string() });
            }
        }

        if let Some(value) = patch.get("allowRouteSkip") {
            let Some(next) = value.as_bool() else {
                return Err(AccountStoreError::bad_request("allowRouteSkip 必须是布尔值"));
            };
            let current = record.get("allowRouteSkip").and_then(Value::as_bool).unwrap_or(true);
            if next != current {
                record.set("allowRouteSkip", Value::Bool(next));
                changes.push(if next { "允许失败后换号".to_string() } else { "失败后不换号".to_string() });
            }
        }

        if let Some(value) = patch.get("checkinEnabled") {
            let Some(next) = value.as_bool() else {
                return Err(AccountStoreError::bad_request("checkinEnabled 必须是布尔值"));
            };
            let current = record.checkin_enabled();
            if next != current {
                record.set_checkin_enabled(next);
                changes.push(if next { "已开启签到".to_string() } else { "已关闭签到".to_string() });
            }
        }

        if let Some(value) = patch.get("proxy") {
            let next = crate::server::core::proxies::normalize_account_proxy(value)
                .map_err(|error| AccountStoreError::new(error.message, error.status_code))?
                .unwrap_or(Value::Null);
            // Node 用 JSON.stringify 比较：形状相同（含键顺序）才算未变化。
            // serde_json 的序列化键序由插入序决定，与 JS 的对象字面量序一致。
            let before = value_or_nullish(record.get("proxy"), Value::Null);
            if next != before {
                // ── 「轮询」档的唯一准入闸门（写入侧收口）────────────────
                // 它只对 OpenCode Zen 有意义：那个免费档不用 API Key、**按 IP
                // 限流**（某个 IP 的额度用完就对这个 IP 一律 429），轮换出口正是
                // 解法；别的家按 Key / 订阅额度计费，轮换出口只会让上游看到一串
                // 互不相关的 IP，属于误用。判据放在这里而不是归一里：归一不认识
                // 记录，而「这条账号是谁家的」只有记录知道（`is_opencode_zen_account`
                // 同时排除同域不同档的 OpenCode Go）。
                //
                // 闸门在**值真的变化**时才判（不是每次提交都判）：设置弹窗每次
                // 保存都会把 proxy 原样发回来，而导入进来的记录可能本来就带着
                // 轮询档（导入刻意不过这道闸，见下）—— 那种账号改个备注名不该
                // 被一条与本次改动无关的规则挡下。批量改代理同样走本函数
                // （store_batch 逐账号调 apply_patch），混选里那几条非 Zen 账号
                // 会各自记入 failed，其余照常生效。
                //
                // **导入（account_transfer）刻意不过这道闸**：导出文件要能原样
                // 搬回来，而导入那一刻本机可能还没有那家提供商（判据会假阴性，
                // 把一条合法记录挡在门外）；那种情况下轮询取用会按「池里没有
                // 候选」如实报错，用户看得见原因也能修。
                if crate::server::core::proxies::is_rotate_config(&next)
                    && !crate::server::core::custom_providers::is_opencode_zen_account(
                        &record.provider(),
                        record.get("baseUrl").and_then(Value::as_str),
                    )
                {
                    return Err(AccountStoreError::bad_request(
                        "轮询出网只对 OpenCode Zen 账号开放：该上游按 IP 限流，\
                         轮换出口可以绕开单个 IP 的 429；别的提供商请用「已保存的代理」",
                    ));
                }
                record.set_proxy(next.clone());
                let label = if next.is_null() {
                    "代理 → 系统代理".to_string()
                } else {
                    let described = describe_account_proxy(Some(&next));
                    let label = described
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("已设置");
                    format!("代理 → {label}")
                };
                changes.push(label);
            }
        }

        if let Some(value) = patch.get("maxConcurrent") {
            // 单账号并发上限：0 = 不限，封顶 999（校验与批量入口同一份，见
            // `normalize_max_concurrent`）。选路消费它时的口径见
            // `routing::max_concurrent_of`（缺失 = 0 = 不限）。
            let next = normalize_max_concurrent(value)?;
            // 缺省记录无此键 = 不限（读侧按 0 处理），所以这里恒存显式数字
            let current = record.get("maxConcurrent").and_then(Value::as_u64).unwrap_or(0);
            if next != current {
                record.set("maxConcurrent", Value::from(next));
                changes.push(if next == 0 {
                    "并发上限 → 不限".to_string()
                } else {
                    format!("并发上限 → {next}")
                });
            }
        }

        if let Some(value) = patch.get("maxRpm") {
            // 单账号每分钟最大请求数（RPM）：0 = 不限，封顶 100000。
            let next = normalize_max_rpm(value)?;
            let current = record.get("maxRpm").and_then(Value::as_u64).unwrap_or(0);
            if next != current {
                record.set("maxRpm", Value::from(next));
                changes.push(if next == 0 {
                    "请求速率上限 → 不限".to_string()
                } else {
                    format!("请求速率上限 → {next} 次/分")
                });
            }
        }

        if let Some(value) = patch.get("rpmWaitSeconds") {
            // 超出 RPM 后的最长排队等待时间（秒）：0 = 不等待，默认 60 秒，封顶 300 秒。
            let next = normalize_rpm_wait_seconds(value)?;
            let current = record
                .get("rpmWaitSeconds")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_RPM_WAIT_SECONDS);
            if next != current {
                record.set("rpmWaitSeconds", Value::from(next));
                changes.push(if next == 0 {
                    "超速最长等待 → 不等待".to_string()
                } else {
                    format!("超速最长等待 → {next} 秒")
                });
            }
        }

        if let Some(value) = patch.get("codexServiceTier") {
            let next = normalize_codex_service_tier(value)?;
            let current = record
                .get("codexServiceTier")
                .and_then(Value::as_str)
                .unwrap_or("");
            if next != current {
                if next.is_empty() {
                    record.remove("codexServiceTier");
                    changes.push("Codex 推理速度 → 跟随默认".to_string());
                } else {
                    record.set("codexServiceTier", Value::String(next.to_string()));
                    let label = match next {
                        "priority" => "快速 (Fast)",
                        "ultrafast" => "超高速 (Ultrafast)",
                        _ => "标准 (Standard)",
                    };
                    changes.push(format!("Codex 推理速度 → {label}"));
                }
            }
        }

        if let Some(value) = patch.get("userAgent") {
            // 空串 / null = 清除；不允许覆盖的提供商忽略旧客户端提交的值。
            let next = crate::server::core::user_agent::normalize_override(&record.provider(), value)?;
            let current = record.get("userAgent").and_then(Value::as_str).unwrap_or("").to_string();
            if next != current {
                if next.is_empty() {
                    record.remove("userAgent");
                    changes.push("User-Agent → 默认".to_string());
                } else {
                    record.set("userAgent", Value::String(next.clone()));
                    changes.push(format!("User-Agent → {next}"));
                }
            }
        }

        if let Some(value) = patch.get("usageQuery") {
            let mut next = Self::normalize_usage_query(value)?;
            let current = Self::normalize_usage_query_lenient(record.get("usageQuery"));
            // 旧客户端只更新开关和间隔时，保留该账号已保存的重试次数。
            if value.is_object() && value.get("retries").is_none() {
                next["retries"] = current["retries"].clone();
            }
            if value.is_object() && value.get("timeoutSeconds").is_none() {
                next["timeoutSeconds"] = current["timeoutSeconds"].clone();
            }
            if value.is_object() && value.get("scheduleMode").is_none() {
                next["scheduleMode"] = current["scheduleMode"].clone();
            }
            if next != current {
                record.set("usageQuery", next.clone());
                changes.push(Self::describe_usage_query(&next));
            }
        }

        if let Some(value) = patch.get("lowBalance") {
            // 每账号的「余额不足处理」（mode + threshold）：同一形态。
            // off 档把阈值归零存放，不留「关了开关还挂着旧阈值」的脏数据。
            // 缺省档按 provider 区分（Cline 免费池不处理，其余跳过阈值 1，
            // 见 usage_records::default_low_balance_mode），比较基准同源 ——
            // 对着缺省值保存不会凭空多一条变更日志、不会物化进记录。
            //
            // 限制器上线后这只是**兼容入口**（旧版前端 / 手工 API 调用还在用）：
            // 新界面只发 `limiters`；同一请求里两个键都出现时，下面 limiters
            // 块会按规则列表重写 lowBalance（限制器是源真值，见那里的说明）。
            let provider = record.provider();
            let next = Self::normalize_low_balance(value, &provider)?;
            let current = Self::normalize_low_balance_lenient(record.get("lowBalance"), &provider);
            if next != current {
                record.set("lowBalance", next.clone());
                changes.push(Self::describe_low_balance(&next));
            }
        }

        if let Some(value) = patch.get("limiterGroups") {
            let groups = limiter::normalize_groups(value).map_err(AccountStoreError::bad_request)?;
            let next = limiter::types::json_of(&groups);
            let current = limiter::types::json_of(&limiter::effective_groups_in(record.fields()));
            if next != current {
                let legacy = limiter::legacy_rules(&groups);
                record.set("limiterGroups", next);
                record.set("limiters", limiter::rules_to_json(&legacy));
                record.set("lowBalance", Self::legacy_low_balance_of(&legacy));
                changes.push(limiter::describe_groups(&groups));
            }
        }

        if let Some(value) = patch.get("limiters").filter(|_| !patch.contains_key("limiterGroups")) {
            // 每账号的「限制器」（余额 / Token 规则列表，源真值）：界面每次保存
            // 都整块发回，与 usageQuery 同一形态。写入侧归一化校验（校验即权威），
            // 比较基准 = 有效规则（记录上没有 limiters 键时由旧 lowBalance /
            // provider 缺省推导）—— 对着现状保存不会凭空多一条变更日志。
            //
            // ── 顺手同步 lowBalance（降级兼容）───────────────────
            // 首条余额规则回写成旧的 {mode, threshold}，没有余额规则就写 off：
            // 用户降级回旧版本时余额限制不丢（Token 规则旧版不认识，忽略即可，
            // 多条余额规则只保首条 —— 旧形状本来就表达不了第二条）。
            let next_rules = limiter::normalize_rules(value, record.fields())
                .map_err(AccountStoreError::bad_request)?;
            let next = limiter::rules_to_json(&next_rules);
            let current = limiter::effective_rules_json_in(record.fields());
            if next != current || record.fields().contains_key("limiterGroups") {
                record.remove("limiterGroups");
                record.set("limiters", next);
                changes.push(limiter::describe_rules(&next_rules));
                record.set("lowBalance", Self::legacy_low_balance_of(&next_rules));
            }
        }

        Ok(changes)
    }

    /// 规则列表 → 旧 `lowBalance` 形状（降级兼容的同步目标）：首条余额规则的
    /// (action, threshold)，没有余额规则 = off（阈值归零，与旧 off 形态一致）。
    fn legacy_low_balance_of(rules: &[limiter::LimiterRule]) -> Value {
        let Some(rule) = rules
            .iter()
            .find(|rule| rule.kind == limiter::LimiterKind::Balance)
        else {
            return json!({ "mode": "off", "threshold": 0.0 });
        };
        let mode = match rule.action {
            limiter::LimiterAction::Skip => "skip",
            limiter::LimiterAction::Disable => "disable",
        };
        json!({ "mode": mode, "threshold": rule.threshold })
    }

    /// `lowBalance` 的写入侧归一化：mode 三选一；非 off 档要求阈值有限且 > 0；
    /// off 档阈值归零。非对象（null / 脏值）一律视为「恢复缺省」= 按 provider
    /// 区分的缺省档（与读侧 `balance_blocked` 的缺省同一口径，见
    /// `usage_records::default_low_balance_mode`）；对象里缺 mode 是不完整的
    /// 表达，按校验失败处理而不是猜。
    fn normalize_low_balance(value: &Value, provider: &str) -> Result<Value, AccountStoreError> {
        let Some(fields) = value.as_object() else {
            return Ok(Self::low_balance_default(provider));
        };
        let mode = fields.get("mode").and_then(Value::as_str).unwrap_or("");
        if !matches!(mode, "off" | "skip" | "disable") {
            return Err(AccountStoreError::bad_request(
                "余额不足的处理方式必须是「不处理 / 跳过 / 禁用」之一",
            ));
        }
        if mode == "off" {
            return Ok(json!({ "mode": "off", "threshold": 0.0 }));
        }
        let threshold = fields
            .get("threshold")
            .and_then(Value::as_f64)
            .ok_or_else(|| AccountStoreError::bad_request("余额阈值必须是大于 0 的数字"))?;
        if !threshold.is_finite() || threshold <= 0.0 {
            return Err(AccountStoreError::bad_request("余额阈值必须是大于 0 的数字"));
        }
        Ok(json!({ "mode": mode, "threshold": threshold }))
    }

    /// `lowBalance` 的缺省形状（无配置 / 无法解析时的口径）：委托
    /// `usage_records::default_low_balance`（按 provider 区分，缺省值与读侧
    /// `balance_blocked` 同源）。
    fn low_balance_default(provider: &str) -> Value {
        crate::server::core::usage_records::default_low_balance(provider)
    }

    /// `lowBalance` 的比较基准（容错，同上）。
    fn normalize_low_balance_lenient(value: Option<&Value>, provider: &str) -> Value {
        Self::normalize_low_balance(value.unwrap_or(&Value::Null), provider)
            .unwrap_or_else(|_| Self::low_balance_default(provider))
    }

    /// 变更提示文案：低于阈值跳过 / 禁用。f64 的 Display 打整数不带小数点
    /// （`100.0` → `100`），与余额列的数字口径一致。
    fn describe_low_balance(next: &Value) -> String {
        let mode = next.get("mode").and_then(Value::as_str).unwrap_or("off");
        let threshold = next.get("threshold").and_then(Value::as_f64).unwrap_or(0.0);
        match mode {
            "skip" => format!("余额不足处理 → 低于 {threshold} 时跳过"),
            "disable" => format!("余额不足处理 → 低于 {threshold} 时禁用"),
            _ => "余额不足处理 → 不处理".to_string(),
        }
    }

    /// 沿优先级顺序把账号上移/下移一位（与相邻账号交换优先级数值）。
    ///
    /// 优先级唯一的前提下，交换能让用户点两下就完成重排序，不用手工去猜一个
    /// 空闲数字 —— 这是唯一性约束下的主要调整入口。
    /// 已在队首/队尾时返回 `{moved:false}`，不算错误。
    ///
    /// 相邻是**全局队列**里的相邻：四家账号混排在同一条队里，上一位 / 下一位
    /// 可能属于另一家，交换后两家的相对顺序随之改变 —— 这正是全局队列的语义。
    pub fn move_account(&self, id: &str, direction: &str) -> Result<Value, AccountStoreError> {
        let _guard = self.guard();
        // 相邻位要靠**全局优先级序**找出来：交换对象可能是另一家账号
        // （全局一条队列），所以这里必须把全部账号读出来排一次 —— 语义要求，
        // 与 `promote_to_front` 同理。但**写**只碰交换的那两行。
        let mut state = self.load(&_guard);
        if !state.accounts.iter().any(|item| item.id() == id) {
            return Err(AccountStoreError::not_found("账号不存在"));
        }
        let mut ordered = state.accounts.clone();
        ordered.sort_by_key(StoredAccount::order_key);
        let index = ordered.iter().position(|item| item.id() == id).unwrap_or(0);
        let down = direction == "down";
        let target = if down {
            index as i64 + 1
        } else {
            index as i64 - 1
        };
        if target < 0 || target >= ordered.len() as i64 {
            // Node 版的路由会给这个结果补上 list（`{ ...result, list }`），
            // 所以这里也带上 —— 前端拿到的响应形状与成功分支一致
            return Ok(json!({
                "moved": false,
                "reason": if down { "已是最后一位" } else { "已是第一位" },
                "list": self.snapshot(&state, Visibility::UserFacing),
            }));
        }

        let target = target as usize;
        let mine = ordered[index].priority();
        let theirs = ordered[target].priority();
        let mine_id = ordered[index].id().to_string();
        let other_id = ordered[target].id().to_string();
        let mine_name = ordered[index].name();
        let theirs_name = ordered[target].name();
        // 只交换这两个账号的优先级；物理顺序保持原样 —— Node 版同样只改这两个
        // 对象的字段（state.accounts 的顺序不动），所以列表的行序不会因为一次
        // 「上移/下移」被整体重排。
        //
        // 两次 UPDATE 放在**一个事务**里：交换是「两行同时改」的原子操作，
        // 中途失败会留下两条记录优先级相同的中间态（破坏唯一性不变量）。
        let now = logging::now_ms();
        let mut mine_record = ordered[index].clone();
        let mut other_record = ordered[target].clone();
        mine_record.set_priority(theirs);
        mine_record.set_updated_at(now);
        other_record.set_priority(mine);
        other_record.set_updated_at(now);
        self.with_conn_mut(&_guard, |conn| {
            let tx = conn.transaction()?;
            sql::update_in_place(&tx, &mine_record)?;
            sql::update_in_place(&tx, &other_record)?;
            tx.commit()
        })?;
        // 快照用同一份内存状态（把那两行的新值写回去），不再多读一次库：
        // 其余账号这一轮没有被动过，库里的值与手里这份一致。
        for record in state.accounts.iter_mut() {
            if record.id() == mine_id {
                record.set_priority(theirs);
                record.set_updated_at(now);
            } else if record.id() == other_id {
                record.set_priority(mine);
                record.set_updated_at(now);
            }
        }
        logging::log_with_level(
            "[Accounts]",
            &format!("↕️  优先级交换: {mine_name}(P{mine}) ⇄ {theirs_name}(P{theirs})"),
            "info",
        );
        Ok(json!({
            "moved": true,
            "id": id,
            "newPriority": theirs,
            "swappedWith": {
                "id": other_id,
                "name": theirs_name,
                "newPriority": mine,
            },
            "list": self.snapshot(&state, Visibility::UserFacing),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 备注名标记只随「真正改到 name」出现：设置表单每次都原样回传 name（含从未
    /// 设过备注的账号），按「提交过」打标会把它们的显示顶成种子值（见 mark_name_custom）。
    #[test]
    fn renaming_marks_name_custom_but_same_value_or_other_fields_do_not() {
        let base = || {
            StoredAccount::from_map(
                json!({ "id": "a1", "provider": "workbuddy", "name": "种子名" })
                    .as_object()
                    .unwrap()
                    .clone(),
            )
        };
        let no_holder = |_| Ok(None);

        // 改名：打标
        let mut record = base();
        let patch = json!({ "name": "新备注" }).as_object().unwrap().clone();
        let changes = AccountStore::apply_patch(&mut record, &patch, no_holder).unwrap();
        assert_eq!(changes, vec!["备注名 → 新备注"]);
        assert_eq!(record.get("nameCustom"), Some(&Value::Bool(true)));

        // 同值提交（表单原样回传）：不打标
        let mut record = base();
        let patch = json!({ "name": "种子名" }).as_object().unwrap().clone();
        let changes = AccountStore::apply_patch(&mut record, &patch, no_holder).unwrap();
        assert!(changes.is_empty());
        assert_eq!(record.get("nameCustom"), None);

        // 改别的字段（优先级）：不打标
        let mut record = base();
        let patch = json!({ "priority": 5 }).as_object().unwrap().clone();
        AccountStore::apply_patch(&mut record, &patch, no_holder).unwrap();
        assert_eq!(record.get("nameCustom"), None);
    }

    #[test]
    fn max_rpm_and_wait_seconds_validate_and_persist() {
        let mut record = StoredAccount::from_map(
            json!({ "id": "a1", "provider": "workbuddy", "name": "限速号" })
                .as_object()
                .unwrap()
                .clone(),
        );
        let no_holder = |_| Ok(None);

        let patch = json!({ "maxRpm": 40, "rpmWaitSeconds": 30 })
            .as_object()
            .unwrap()
            .clone();
        let changes = AccountStore::apply_patch(&mut record, &patch, no_holder).unwrap();
        assert_eq!(changes, vec!["请求速率上限 → 40 次/分", "超速最长等待 → 30 秒"]);
        assert_eq!(record.get("maxRpm"), Some(&Value::from(40)));
        assert_eq!(record.get("rpmWaitSeconds"), Some(&Value::from(30)));

        // 设为 0（不限 / 不等待）
        let patch_zero = json!({ "maxRpm": 0, "rpmWaitSeconds": 0 })
            .as_object()
            .unwrap()
            .clone();
        let changes_zero = AccountStore::apply_patch(&mut record, &patch_zero, no_holder).unwrap();
        assert_eq!(changes_zero, vec!["请求速率上限 → 不限", "超速最长等待 → 不等待"]);

        // 越界与非法类型返回 400
        let too_high_rpm = json!({ "maxRpm": 100_001 }).as_object().unwrap().clone();
        assert!(AccountStore::apply_patch(&mut record, &too_high_rpm, no_holder).is_err());
        let too_high_wait = json!({ "rpmWaitSeconds": 301 }).as_object().unwrap().clone();
        assert!(AccountStore::apply_patch(&mut record, &too_high_wait, no_holder).is_err());
        let negative_rpm = json!({ "maxRpm": -1 }).as_object().unwrap().clone();
        assert!(AccountStore::apply_patch(&mut record, &negative_rpm, no_holder).is_err());
    }
}
