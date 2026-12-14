//! 启动装配：把「已安装的插件包」变成「可用的适配器」。
//!
//! ── 这一步在整个架构里的位置 ────────────────────────────────
//! `bootstrap()` 之前，插件只是一个躺在磁盘上的二进制。这一步做四件事：
//!   1. 读 `plugins.json`（装了什么、哪个版本、启停状态）；
//!   2. 对每个启用的包分别 spawn 宿主进程并握手；
//!   3. 为握手回来的每个 provider 建一个 [`RpcAdapter`]；
//!   4. 塞进运行时注册表 —— 之后 `adapter_by_id(id)` 就能查到它们。
//!
//! ── 为什么失败不阻断启动 ────────────────────────────────────
//! 插件是**可选增强**：没装、装坏了、版本不匹配，网关都必须照常跑（内置
//! 21 家仍然工作）。所以这里所有错误都只记日志，不往上传。
//!
//! ── 为什么是后台任务 ────────────────────────────────────────
//! 握手可能要几秒（插件启动 + 一次性模型目录同步）。放在 `bootstrap()`
//! 的同步路径里会让「点开应用」多等这几秒，而这几秒内网关本来也还没开始
//! 接请求。所以 spawn 出去，第一次真正用到插件家时 `ensure()` 会等它。

use std::sync::Arc;
use std::time::Duration;

use agent2api_provider_protocol as proto;
use futures::{stream, StreamExt};

use crate::server::core::account_store::AccountStore;
use crate::server::core::providers::ProviderKind;
use crate::server::logging;

use super::install::{self, PackRegistry};
use super::rpc::{HostOptions, RpcAdapter};
use super::{registry, GatewayCallbacks, Host};

/// 网关侧回调的真实实现：把插件的 `store.*` 接到账号库上。
///
/// ── 形状上的两条约定（改之前先读）────────────────────────────
///   1. **`secret` 是插件自己的 JSON**，网关不解析、不改写。它进账号记录的
///      `secret` 键，读的时候原样还回去 —— 网关只负责「存住」。
///   2. **`public` 是给界面看的**，插件写什么就是什么。网关的账号列表会把
///      它并进公开形态（`extra`），于是插件家不需要改前端的账号页。
pub struct StoreCallbacks {
    store: AccountStore,
    // 只由网关安装清单赋予，不接受插件回调参数中的 provider/owner 作为范围。
    allowed_providers: std::sync::RwLock<std::collections::HashSet<String>>,
}

impl StoreCallbacks {
    /// 未绑定插件包的回调默认没有账号/设置权限；真实宿主由 for_providers 授权。
    pub fn new(store: AccountStore) -> Self {
        Self { store, allowed_providers: std::sync::RwLock::new(std::collections::HashSet::new()) }
    }

    pub(super) fn for_providers(store: AccountStore, providers: Vec<String>) -> Self {
        Self { store, allowed_providers: std::sync::RwLock::new(providers.into_iter().collect()) }
    }

    pub(super) fn authorize_providers(&self, providers: Vec<String>) {
        *self.allowed_providers.write().unwrap_or_else(|error| error.into_inner()) = providers.into_iter().collect();
    }

    fn check_provider(&self, provider: &str) -> Result<(), proto::WireError> {
        if provider.is_empty() || !self.provider_allowed(provider) {
            return Err(proto::WireError::with_code(
                "提供商不属于当前插件包", super::CALLBACK_FORBIDDEN,
            ));
        }
        Ok(())
    }

    fn check_account(&self, account: &str, provider: Option<&str>) -> Result<String, proto::WireError> {
        if account.is_empty() {
            return Err(proto::WireError::with_code("账号不存在", proto::WireError::NOT_FOUND));
        }
        let actual = self.store.account_provider_of(account)
            .ok_or_else(|| proto::WireError::with_code("账号不存在", proto::WireError::NOT_FOUND))?;
        self.check_provider(&actual)?;
        if provider.is_some_and(|requested| requested != actual) {
            return Err(proto::WireError::with_code(
                "账号不属于请求的提供商", super::CALLBACK_FORBIDDEN,
            ));
        }
        Ok(actual)
    }
}

/// 一条账号记录的 `secret` / `public` 分界。
///
/// 插件家的账号在库里就是普通账号记录，只是多了两个键：`pluginSecret`
/// （不透明 JSON）与 `pluginPublic`（给界面看的）。用独立键而不是复用
/// `accessToken` 那些字段，是为了让「这条账号属于插件」这件事一眼可见 ——
/// 内置家的刷新路径看到它会直接跳过（它们只认自己的字段）。
/// 键名的事实来源在 `account_store::plugin_accounts`（读写都在那里）。
impl GatewayCallbacks for StoreCallbacks {
    fn account_provider(&self, account: &str) -> Option<String> {
        self.store.account_provider_of(account)
    }

    fn account_name(&self, account: &str) -> Option<String> {
        if account.is_empty() || self.check_account(account, None).is_err() {
            return None;
        }
        self.store
            .route_account(account)?
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    }

    fn provider_allowed(&self, provider: &str) -> bool {
        self.allowed_providers.read().is_ok_and(|providers| providers.contains(provider))
    }

    fn store_get(
        &self,
        provider: String,
        account: String,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_provider(&provider)?;
            // 空 id = 已授权 provider 的队首账号；不向默认 WorkBuddy 回落。
            let id = if account.is_empty() {
                let store = self.store.clone();
                let provider = provider.clone();
                crate::server::core::blocking::run(move || {
                    store.route_account_ids_for_provider(&provider).into_iter().next()
                }).await.map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?
            } else {
                Some(account)
            };
            let Some(id) = id else {
                return Err(proto::WireError::with_code(
                    format!("{provider} 没有可用账号"),
                    proto::WireError::NOT_FOUND,
                ));
            };
            self.check_account(&id, Some(&provider))?;
            let store = self.store.clone();
            let record = crate::server::core::blocking::run(move || store.plugin_account(&id)).await
                .map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?;
            let Some(record) = record else {
                return Err(proto::WireError::with_code(
                    "账号不存在",
                    proto::WireError::NOT_FOUND,
                ));
            };
            // 读归属与读记录之间可能有并行迁移；出口再次核对，不泄漏错家 secret。
            if record.get("provider").and_then(serde_json::Value::as_str) != Some(provider.as_str()) {
                return Err(proto::WireError::with_code(
                    "账号不属于请求的提供商", super::CALLBACK_FORBIDDEN,
                ));
            }
            Ok(record)
        })
    }

    fn store_list(
        &self,
        provider: String,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_provider(&provider)?;
            let store = self.store.clone();
            let list = crate::server::core::blocking::run(move || {
                store.route_account_ids_for_provider(&provider).into_iter()
                    .filter_map(|id| store.plugin_account(&id))
                    .filter(|record| record.get("provider").and_then(serde_json::Value::as_str) == Some(provider.as_str()))
                    .collect::<Vec<_>>()
            }).await.map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?;
            Ok(serde_json::Value::Array(list))
        })
    }

    fn store_update(
        &self,
        account: String,
        expect: serde_json::Value,
        secret: serde_json::Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            let provider = self.check_account(&account, None)?;
            let store = self.store.clone();
            let updated = crate::server::core::blocking::run(move || {
                if store.account_provider_of(&account).as_deref() != Some(provider.as_str()) {
                    return Err("账号归属已变化".to_string());
                }
                store.plugin_update_secret(&account, &expect, &secret)
            }).await.map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?;
            match updated {
                Ok(true) => Ok(serde_json::json!({ "updated": true })),
                // 「期望值已变」不是错误：说明另一个刷新先落盘了，
                // 插件应当重新读一遍再决定，而不是重试写。
                Ok(false) => Ok(serde_json::json!({ "updated": false })),
                Err(message) => Err(proto::WireError::with_code(message, proto::WireError::INTERNAL)),
            }
        })
    }

    fn store_update_with_public(
        &self,
        account: String,
        expect: serde_json::Value,
        secret: serde_json::Value,
        public: serde_json::Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            let provider = self.check_account(&account, None)?;
            let view = if public.is_object() {
                Some(public)
            } else if let Some(adapter) = registry::callback_adapter(&provider) {
                adapter.plugin_account_view(&secret).await.ok()
            } else {
                None
            };
            // account_view 可能等待 RPC；写之前复核归属，不能借等待窗口切到包外账号。
            self.check_account(&account, Some(&provider))?;
            let store = self.store.clone();
            crate::server::core::blocking::run(move || {
                if store.account_provider_of(&account).as_deref() != Some(provider.as_str()) {
                    return Err("账号归属已变化".to_string());
                }
                store.plugin_update_account(&account, &expect, &secret, view.as_ref())
            }).await.map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?
                .map(|updated| serde_json::json!({ "updated": updated }))
                .map_err(|message| proto::WireError::with_code(message, proto::WireError::INTERNAL))
        })
    }

    fn store_mark_limited(
        &self,
        account: String,
        model: String,
        reset_at: Option<i64>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), proto::WireError>> + Send + '_>>
    {
        Box::pin(async move {
            let provider = self.check_account(&account, None)?;
            let store = self.store.clone();
            crate::server::core::blocking::run(move || {
                if store.account_provider_of(&account).as_deref() != Some(provider.as_str()) {
                    return Err("账号归属已变化".to_string());
                }
                let class = crate::server::core::providers::adapter::UpstreamErrorClass::QuotaLimited {
                    status: 429, upstream_code: None, reset_at, message: "插件上报限额".into(),
                };
                let decision = crate::server::core::upstream::error_policy::decide(&provider, &model, &class, 429,
                    &serde_json::json!({ "resetAt": reset_at }), false, false);
                if decision.cooldown() {
                    store.mark_policy_cooldown(&account, &model, decision.scope, 429, None,
                        reset_at, "插件上报限额", &decision.rule, decision.floor_ms);
                }
                Ok(())
            }).await.map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?
                .map_err(|message| proto::WireError::with_code(message, super::CALLBACK_FORBIDDEN))
        })
    }

    fn ledger_get(
        &self,
        account: String,
        kind: String,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_account(&account, None)?;
            Ok(self.store.plugin_ledger(&account, &kind))
        })
    }

    fn ledger_put(
        &self,
        account: String,
        kind: String,
        value: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), proto::WireError>> + Send + '_>>
    {
        Box::pin(async move {
            self.check_account(&account, None)?;
            self.store
                .plugin_set_ledger(&account, &kind, &value)
                .map_err(|message| proto::WireError::with_code(message, proto::WireError::INTERNAL))
        })
    }

    fn settings_get(
        &self,
        provider: String,
        key: String,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_provider(&provider)?;
            // ── 两个**网关已持有**的开关（不是插件自己的设置）─────────────
            // 「网关自带提示词」的开关与正文覆盖存在网关的 `config.json` 里
            // （设置页「系统提示词 → 按提供商」那一栏，用户在那儿拨）。
            // 装上插件后，装配那段提示词的代码在插件里，它必须能读到同一份
            // 用户配置 —— 否则界面上拨了开关、实际发出去的请求不变，是那种
            // 「显示正常但没有生效」的最难查的一类。
            //
            // 用两个**约定键名**而不是把整份配置摊给插件：插件只需要问它要
            // 的那两项，网关也只回答这两项。
            match key.as_str() {
                "upstreamHeaders" if matches!(
                    crate::server::core::providers::kind_from_id(&provider),
                    Some(ProviderKind::ClineFree)
                ) => {
                    let overrides: std::collections::BTreeMap<_, _> =
                        crate::server::config::cline_upstream_overrides().into_iter().collect();
                    return Ok(serde_json::json!(overrides));
                }
                super::rpc_cache::SETTING_MODEL_CATALOG => {
                    return Ok(super::rpc_cache::snapshot(&provider)
                        .and_then(|list| serde_json::to_value(list).ok())
                        .unwrap_or(serde_json::Value::Null));
                }
                crate::server::config::PLUGIN_SETTING_GATEWAY_PROMPT => {
                    let enabled = crate::server::config::gateway_prompt_enabled(&provider);
                    return Ok(serde_json::Value::Bool(enabled));
                }
                crate::server::config::PLUGIN_SETTING_GATEWAY_PROMPT_TEXT => {
                    let blocks = crate::server::config::gateway_prompt_text(&provider);
                    return Ok(match blocks {
                        Some(blocks) => serde_json::json!({
                            "identity": blocks.identity,
                            "stable": blocks.stable,
                            "dynamic": blocks.dynamic,
                        }),
                        None => serde_json::Value::Null,
                    });
                }
                _ => {}
            }
            if let Some(source_id) = super::provider_settings::upstream_source(&provider, &key) {
                return Ok(crate::server::core::upstream_versions::cached_version(&source_id)
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null));
            }
            let owner = super::provider_settings::storage_provider(&provider, &key);
            self.check_provider(&owner)?;
            let path = plugin_settings_key(&owner, &key);
            let value = crate::server::config::with_raw(|raw| raw.get(&path).cloned())
                .flatten()
                .unwrap_or(serde_json::Value::Null);
            Ok(value)
        })
    }

    fn settings_set(
        &self,
        provider: String,
        key: String,
        value: serde_json::Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), proto::WireError>> + Send + '_>>
    {
        Box::pin(async move {
            self.check_provider(&provider)?;
            let path = plugin_settings_key(&provider, &key);
            crate::server::config::update_raw_field(&path, value);
            Ok(())
        })
    }

    fn media_asset_call(
        &self,
        provider: String,
        account: String,
        operation: String,
        payload: serde_json::Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_provider(&provider)?;
            self.check_account(&account, Some(&provider))?;
            let store = self.store.clone();
            crate::server::core::blocking::run(move || {
                persistent_media_asset_call(&store, &provider, &account, &operation, &payload)
            }).await
                .map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?
                .map_err(|message| proto::WireError::with_code(message, "bad_params"))
        })
    }

    fn media_task_call(
        &self,
        provider: String,
        account: String,
        operation: String,
        payload: serde_json::Value,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<serde_json::Value, proto::WireError>> + Send + '_>,
    > {
        Box::pin(async move {
            self.check_provider(&provider)?;
            self.check_account(&account, Some(&provider))?;
            let store = self.store.clone();
            crate::server::core::blocking::run(move || {
                persistent_media_task_call(&store, &provider, &account, &operation, &payload)
            }).await
                .map_err(|error| proto::WireError::with_code(error.message, proto::WireError::INTERNAL))?
                .map_err(|message| proto::WireError::with_code(message, "bad_params"))
        })
    }

    fn log(&self, level: String, message: String) {
        super::logs::receive(&self.store, &level, &message, serde_json::Value::Null);
    }

    fn log_context(&self, level: String, message: String, context: serde_json::Value) {
        super::logs::receive(&self.store, &level, &message, context);
    }

    fn notify(&self, kind: String, payload: serde_json::Value) {
        if kind == "models_changed" {
            super::model_sync::notify(&payload);
            return;
        }
        logging::log("Plugin", &format!("通知 {kind}: {payload}"));
    }
}

/// Dispatch host-owned media storage operations. The account and provider values
/// have already been resolved from the host account store; payloads never select ownership.
fn persistent_media_asset_call(
    accounts: &AccountStore,
    provider: &str,
    account: &str,
    operation: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    use base64::Engine;
    use sha2::Digest;
    use crate::server::db::provider_media_tasks::{Create, Status, Store as TaskStore};

    let db = accounts.database().cloned().ok_or("媒体数据库不可用")?;
    let tasks = TaskStore::new(db.clone());
    let assets = crate::server::db::provider_media_assets::Store::new(db)?;

    let field = |key: &str| payload.get(key).and_then(serde_json::Value::as_str).unwrap_or("");
    let now = media_now_ms();
    match operation {
        "media.asset.begin" => {
            let kind = field("kind");
            let mime = field("mime");
            let request = serde_json::json!({
                "operation": "provider_media_asset",
                "kind": kind,
                "mime": mime
            }).to_string();
            let digest = sha2::Sha256::digest(request.as_bytes());
            let digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let task = if let Some(task_id) = payload.get("task_id").and_then(serde_json::Value::as_str) {
                if task_id.is_empty() || task_id.len() > 128 {
                    return Err("媒体任务 ID 无效".into());
                }
                let existing = tasks.get(provider, account, task_id)?
                    .ok_or("媒体任务不存在或无权访问")?;
                if existing.status != Status::Processing || existing.media_kind != kind || existing.resource_id.is_some() {
                    return Err("媒体任务状态、类型或输出资源不允许开始上传".into());
                }
                existing
            } else {
                let task_id = crate::server::core::protocol::random_id("media_task");
                tasks.create(Create {
                    task_id,
                    provider_id: provider.to_string(),
                    account_id: account.to_string(),
                    media_kind: kind.to_string(),
                    request_json: request,
                    request_digest: digest,
                    idempotency_key: None,
                    api_key_id: None,
                    now,
                    expires_at: None,
                })?
            };
            match assets.begin(provider, account, &task.task_id, kind, mime, now, None) {
                Ok(asset) => Ok(serde_json::json!({
                    "task_id": task.task_id,
                    "resource_id": asset.resource_id,
                    "offset": 0,
                    "mime": asset.mime_type
                })),
                Err(error) => {
                    let _ = tasks.advance(provider, account, &task.task_id, task.revision,
                        Status::Failed, None, None, Some("asset_begin_failed"), Some(&error), media_now_ms());
                    Err(error)
                }
            }
        }
        "media.asset.append" => {
            let resource_id = field("resource_id");
            let offset = payload.get("offset").and_then(serde_json::Value::as_u64)
                .ok_or("媒体分片偏移无效")?;
            let encoded = field("data");
            if encoded.is_empty() || encoded.len() > 64 * 1024 {
                return Err("媒体分片编码大小无效".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)
                .map_err(|_| "媒体分片 Base64 无效")?;
            if bytes.is_empty() || bytes.len() > 48 * 1024 {
                return Err("单次媒体分片不得超过 48 KiB".into());
            }
            let next = assets.append(provider, account, resource_id, offset, &bytes)?;
            Ok(serde_json::json!({ "next_offset": next }))
        }
        "media.asset.seal" => {
            let resource_id = field("resource_id");
            let asset = assets.seal_and_complete(provider, account, resource_id)?;
            Ok(serde_json::json!({
                "task_id": asset.task_id,
                "resource_id": asset.resource_id,
                "mime": asset.mime_type,
                "byte_length": asset.byte_length,
                "sha256": asset.sha256,
                "state": asset.state
            }))
        }
        "media.asset.list" => {
            let raw_limit = payload.get("limit").and_then(serde_json::Value::as_u64).unwrap_or(50);
            if raw_limit == 0 || raw_limit > 50 { return Err("媒体历史列表上限为 50".into()); }
            let items = assets.list(provider, account, raw_limit as usize, None, None)?
                .into_iter().filter(|asset| asset.state == "sealed").collect::<Vec<_>>();
            serde_json::to_value(items).map_err(|error| error.to_string())
        }
        "media.asset.read" => {
            let resource_id = field("resource_id");
            let offset = payload.get("offset").and_then(serde_json::Value::as_u64)
                .ok_or("媒体读取偏移无效")?;
            let raw_length = payload.get("length").and_then(serde_json::Value::as_u64)
                .unwrap_or(48 * 1024);
            if raw_length == 0 || raw_length > 48 * 1024 { return Err("单次媒体读取不得超过 48 KiB".into()); }
            let (asset, bytes) = assets.read_range(provider, account, resource_id, offset, raw_length as usize)?;
            Ok(serde_json::json!({
                "resource_id": asset.resource_id,
                "offset": offset,
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "done": offset.saturating_add(bytes.len() as u64) >= asset.byte_length.unwrap_or(0),
                "byte_length": asset.byte_length,
                "mime": asset.mime_type
            }))
        }
        "media.asset.clear_all" => {
            const BATCH: usize = 50;
            const MAX_DELETE: usize = 1000;
            let mut deleted = 0usize;
            let mut deleted_ids = Vec::new();
            for _ in 0..(MAX_DELETE / BATCH) {
                let batch = assets.list(provider, account, BATCH, None, None)?;
                if batch.is_empty() { break; }
                let mut batch_deleted = 0usize;
                for asset in batch {
                    if assets.delete(provider, account, &asset.resource_id)? {
                        batch_deleted += 1;
                        deleted_ids.push(asset.resource_id);
                    }
                }
                deleted += batch_deleted;
                if batch_deleted == 0 { break; }
            }
            let remaining = !assets.list(provider, account, 1, None, None)?.is_empty();
            Ok(serde_json::json!({
                "deleted": deleted,
                "deleted_ids": deleted_ids,
                "limit": MAX_DELETE,
                "truncated": remaining
            }))
        }
        "media.asset.delete" => {
            let deleted = assets.delete(provider, account, field("resource_id"))?;
            Ok(serde_json::json!({ "deleted": deleted }))
        }
        _ => Err("未知的宿主持久化媒体操作".into()),
    }
}

/// Dispatch provider task lifecycle operations. Ownership and task IDs are host-controlled.
fn persistent_media_task_call(
    accounts: &AccountStore,
    provider: &str,
    account: &str,
    operation: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    use crate::server::db::provider_media_tasks::{Create, Status, Store as TaskStore};
    use sha2::{Digest, Sha256};

    let db = accounts.database().cloned().ok_or("媒体数据库不可用")?;
    let tasks = TaskStore::new(db);
    let now = media_now_ms();
    let text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str).unwrap_or("");
    let optional_text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str);
    let view = |task: &crate::server::db::provider_media_tasks::Task| serde_json::json!({
        "task_id":task.task_id,
        "media_kind":task.media_kind,
        "status":task.status,
        "upstream_task_id":task.upstream_task_id,
        "resource_id":task.resource_id,
        "error_code":task.error_code,
        "error_message":task.error_message.as_deref().map(super::redact_diagnostic),
        "cancel_requested":task.cancel_requested,
        "poll_attempts":task.poll_attempts,
        "revision":task.revision,
        "created_at":task.created_at,
        "updated_at":task.updated_at,
        "expires_at":task.expires_at
    });

    match operation {
        "task.create" => {
            let media_kind = text("media_kind");
            if !matches!(media_kind, "image" | "video") { return Err("媒体任务类型无效".into()); }
            let request = payload.get("request").ok_or("媒体任务缺少请求数据")?;
            if !request.is_object() { return Err("媒体任务请求必须是 JSON 对象".into()); }
            let request_json = serde_json::to_string(request).map_err(|_| "媒体任务请求无法序列化")?;
            if request_json.len() > 64 * 1024 { return Err("媒体任务请求超过 64 KiB".into()); }
            // The idempotency digest covers both the media kind and the normalized
            // request. Reusing a key for an image instead of a video is a conflict.
            let digest_input = serde_json::to_vec(&serde_json::json!({
                "media_kind": media_kind,
                "request": request
            })).map_err(|_| "媒体任务摘要无法计算")?;
            let digest = Sha256::digest(&digest_input);
            let request_digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let idempotency_key = match payload.get("idempotency_key") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) => Some(value.clone()),
                _ => return Err("媒体任务幂等键必须是字符串或 null".into()),
            };
            if idempotency_key.as_ref().is_some_and(|key| {
                key.is_empty() || key.trim() != key || key.len() > 256
                    || key.chars().any(char::is_control)
            }) {
                return Err("媒体任务幂等键无效".into());
            }
            let expires_at = match payload.get("expires_at") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(value.as_i64().ok_or("媒体任务过期时间必须是整数或 null")?),
            };
            let task = tasks.create(Create {
                task_id: crate::server::core::protocol::random_id("media_task"),
                provider_id: provider.to_string(),
                account_id: account.to_string(),
                media_kind: media_kind.to_string(),
                request_json,
                request_digest: request_digest.clone(),
                idempotency_key,
                api_key_id: None,
                now,
                expires_at,
            })?;
            Ok(view(&task))
        }
        "task.get" => {
            let task = tasks.get(provider, account, text("task_id"))?
                .ok_or("媒体任务不存在或无权访问")?;
            Ok(view(&task))
        }
        "task.advance" => {
            let task_id = text("task_id");
            let revision = payload.get("revision").and_then(serde_json::Value::as_u64)
                .ok_or("媒体任务 revision 无效")?;
            let status_name = text("status");
            let status: Status = serde_json::from_value(serde_json::json!(status_name))
                .map_err(|_| "媒体任务状态无效")?;
            let upstream_task_id = match payload.get("upstream_task_id") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) => Some(value.as_str()),
                _ => return Err("上游媒体任务 ID 必须是字符串或 null".into()),
            };
            if upstream_task_id.is_some_and(|value| {
                value.is_empty() || value.trim() != value || value.len() > 256
                    || value.chars().any(char::is_control)
            }) {
                return Err("上游媒体任务 ID 无效".into());
            }
            let resource_id = match payload.get("resource_id") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) => Some(value.as_str()),
                _ => return Err("媒体输出资源 ID 必须是字符串或 null".into()),
            };
            if resource_id.is_some_and(|value| {
                value.is_empty() || value.trim() != value || value.len() > 128
                    || value.chars().any(char::is_control)
            }) {
                return Err("媒体输出资源 ID 无效".into());
            }
            let error_code = match payload.get("error_code") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) => Some(value.as_str()),
                _ => return Err("媒体错误代码必须是字符串或 null".into()),
            };
            if error_code.is_some_and(|value| {
                value.is_empty() || value.len() > 64
                    || !value.bytes().all(|byte| byte.is_ascii_alphanumeric()
                        || matches!(byte, b'_' | b'-' | b'.'))
            }) {
                return Err("媒体错误代码格式无效".into());
            }
            let error_message = match payload.get("error_message") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) => Some(value.as_str()),
                _ => return Err("媒体错误信息必须是字符串或 null".into()),
            }.map(|value| {
                let bounded = value.chars().take(2048).collect::<String>();
                super::redact_diagnostic(&bounded).chars().take(512).collect::<String>()
            });
            let task = tasks.advance(provider, account, task_id, revision, status,
                upstream_task_id, resource_id, error_code, error_message.as_deref(), now)?;
            Ok(view(&task))
        }
        "task.request_cancel" => {
            let task = tasks.request_cancel(provider, account, text("task_id"), now)?;
            Ok(view(&task))
        }
        "task.list_recoverable" => {
            // This RPC includes the stored request body for the provider worker.
            // Return one item only to stay well below the 256 KiB native-call envelope.
            let limit = payload.get("limit").and_then(serde_json::Value::as_u64).unwrap_or(1);
            if limit != 1 { return Err("媒体任务恢复调用每次只能读取一项".into()); }
            let kind = optional_text("media_kind").ok_or("媒体任务恢复调用必须指定类型")?;
            if !matches!(kind, "image" | "video") { return Err("媒体任务类型筛选无效".into()); }
            let recoverable = tasks.list_recoverable_for_account_kind(provider, account, kind, limit as usize)?;
            let items = recoverable.iter().map(|task| {
                    // Only the provider's trusted, account-scoped worker receives its
                    // own request body; management API projections never expose it.
                    let mut item = view(task);
                    item["request"] = serde_json::from_str(&task.request_json)
                        .unwrap_or(serde_json::Value::Null);
                    item
                }).collect::<Vec<_>>();
            Ok(serde_json::json!({"data":items}))
        }
        _ => Err("未知的宿主持久化媒体任务操作".into()),
    }
}

fn media_now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64
}

/// 插件设置的键前缀（`plugin.<provider>.<key>`）。
///
/// 加前缀而不是裸用 `key`：插件是第三方代码，它写什么键名都可能，直接落进
/// 顶层会与网关自己的配置撞名（`apiKey` / `routing` 那些）。
fn plugin_settings_key(provider: &str, key: &str) -> String {
    format!("plugin.{provider}.{key}")
}

/// 启动装配（`bootstrap` 里调；失败只记日志）。
///
/// ── 返回的宿主为什么是 `Option` ────────────────────────────
/// 没装任何插件包是**正常状态**（内置家仍然工作）。返回 `None` 时调用方
/// 什么都不用做。
pub async fn start(store: AccountStore) -> Option<Arc<Host>> {
    let registry_file = PackRegistry::load();
    let owners = super::ownership::owners(&registry_file);
    super::startup::configure_packs(&registry_file);
    let packs = async {
        let mut jobs: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send + '_>>> = Vec::new();
        for (index, pack) in registry_file.packs.iter().enumerate().filter(|(_, pack)| pack.enabled) {
            let store = store.clone();
            let owners = &owners;
            jobs.push(Box::pin(async move { (index, start_pack_tracked(store, pack, owners, None).await) }));
        }
        let mut loading = stream::iter(jobs).buffer_unordered(4);
        let mut first: Option<(usize, Arc<Host>)> = None;
        while let Some((index, result)) = loading.next().await {
            if let Some((host, _)) = result {
                if first.as_ref().is_none_or(|(previous, _)| index < *previous) {
                    first = Some((index, host));
                }
            }
        }
        first.map(|(_, host)| host)
    };
    let (first, scripts) = tokio::join!(packs, super::script::start(store.clone()));
    if first.is_some() {
        crate::server::core::providers::adapter::restore_cached_catalogs();
        if crate::server::core::checkin_schedules::extend_plugin_providers_once() {
            logging::log("[Checkin]", "新安装插件的每日签到提供商已补入已有签到范围");
        }
        super::schedules::wake();
    }
    if let Err(error) = scripts {
        logging::log("[Plugin]", &format!("脚本插件启动失败：{error}"));
    }
    first.or_else(super::script::host)
}

pub(super) async fn start_pack_with_source(
    store: AccountStore,
    pack: &install::InstalledPack,
    owners: &std::collections::BTreeMap<String, String>,
    source: Option<super::packages::provenance::StartSource>,
) -> Option<(Arc<Host>, Option<super::packages::provenance::StartReceipt>)> {
    super::startup::configure_packs(&PackRegistry::load());
    Box::pin(start_pack_tracked(store, pack, owners, source)).await
}

async fn start_pack_tracked(
    store: AccountStore,
    pack: &install::InstalledPack,
    owners: &std::collections::BTreeMap<String, String>,
    source: Option<super::packages::provenance::StartSource>,
) -> Option<(Arc<Host>, Option<super::packages::provenance::StartReceipt>)> {
    let loading = super::startup::begin(vec![pack.id.clone()], super::startup::Phase::Starting);
    if let Some(reason) = super::ownership::unavailable_reason(pack) {
        loading.block(&reason);
        return None;
    }
    let mut claim: Option<super::packages::provenance::StartClaim> = None;
    match start_pack_inner(store, pack, owners, &loading.attempt, source, &mut claim).await {
        Ok(host) => {
            let receipt = claim.and_then(|claim| claim.observe_loaded());
            loading.finish();
            crate::server::core::upstream_versions::wake();
            Some((host, receipt))
        }
        Err(error) => { loading.fail(&error); None }
    }
}

async fn start_pack_inner(
    store: AccountStore,
    pack: &install::InstalledPack,
    owners: &std::collections::BTreeMap<String, String>,
    attempt: &super::startup::Attempt,
    source: Option<super::packages::provenance::StartSource>,
    start_claim: &mut Option<super::packages::provenance::StartClaim>,
) -> Result<Arc<Host>, String> {
    // 入口路径与清单都在版本目录里。清单读不出来不致命 —— 入口路径注册表里
    // 也有一份（`InstalledPack::entry`），但**必须**复核协议版本，否则一个
    // 旧版插件会在握手时被当成新版用。
    if let Some(reason) = super::compatibility::installed_error(pack) {
        logging::log("[Plugin]", &reason);
        return Err(reason);
    }
    let dir = install::plugins_dir().join(&pack.id).join(&pack.version);
    let manifest = match install::read_manifest(&dir) {
        Ok(manifest) => {
            if let Err(reason) = install::validate_manifest(&manifest, proto::PROTOCOL_VERSION) {
                logging::log("Plugin", &format!("插件包「{}」不可用：{reason}", pack.id));
                return Err(reason);
            }
            Some(manifest)
        }
        Err(reason) => {
            logging::log("Plugin", &format!("插件包「{}」清单读不出来：{reason}", pack.id));
            return Err(reason);
        }
    };

    // ── 入口路径：清单优先，注册表兜底 ────────────────────────────
    // 清单里是按目标三元组分列的（一个包可以带多平台二进制），注册表里
    // 只记了安装时那一条。以清单为准才能让「同一个包在另一台机器上装」
    // 也选对文件；注册表那条是清单读不到时的退路。
    let entry = manifest
        .as_ref()
        .and_then(|manifest| install::entry_for_target(manifest, &super::wasm::manifest::TARGET))
        .ok_or_else(|| super::support::LEGACY_REASON.to_string())?;
    let exe = dir.join(&entry);
    if !exe.exists() {
        return Err(format!("插件入口不存在（{}）", exe.display()));
    }
    let wasm = match manifest.as_ref().map(|manifest| super::wasm::manifest::read(&dir, manifest)).transpose() {
        Ok(wasm) => wasm.flatten(),
        Err(reason) => { logging::log("Plugin", &format!("插件包「{}」不可用：{reason}", pack.id)); return Err(reason); }
    };
    if wasm.as_ref().is_some_and(|options| crate::server::core::providers::availability::is_suspended(&options.provider)) {
        return Err(format!("提供商 {} 当前已暂停开放，未启动该 Wasm 插件", wasm.as_ref().map(|options| options.provider.as_str()).unwrap_or("")));
    }
    if let Some(manifest) = &manifest {
        let (signature, problem) = install::verify_signature(&dir, manifest, &super::host_target());
        if signature == install::SignatureState::Invalid || pack.signed && !signature.is_signed() {
            return Err(format!("插件包「{}」完整性复核失败：{}", pack.id, problem.unwrap_or_default()));
        }
    }
    if wasm.is_none() { return Err(super::support::LEGACY_REASON.to_string()); }

    let options = HostOptions {
        wasm,
        cwd: exe.parent().map(std::path::Path::to_path_buf),
        data_dir: install::plugins_dir().join(&pack.id).display().to_string(),
        init_timeout: Duration::from_secs(30),
        startup: Some(attempt.clone()),
        loopback_port: loopback_port(),
        ..HostOptions::new(exe)
    };
    // 包范围由网关安装清单与当前所有权决定；不能仅信任插件 init 自报任意 ID。
    // 包内声明的 ID 可共享账号与设置（含停用的同包家），另包与本体 ID 不获授权。
    let allowed: Vec<String> = owners.iter()
        .filter(|(_, owner)| *owner == &pack.id)
        .map(|(provider, _)| provider.clone())
        .collect();
    let callbacks = Arc::new(StoreCallbacks::for_providers(store, allowed));
    let host = match source.filter(|source| source.matches_pack(pack)) {
        Some(source) => {
            let (host, claim) = source.new_host(options, callbacks);
            *start_claim = claim;
            host
        }
        None => Arc::new(Host::new(options, callbacks)),
    };
    attempt.attach(&host);
    super::runtime::install_pack(&pack.id, super::ownership::category(&dir), host.clone());
    match Box::pin(host.ensure()).await {
        Ok(providers) => {
            attempt.phase(super::startup::Phase::Registering);
            let enabled_ids: Vec<String> = providers.iter().map(|info| info.id.0.clone())
                .filter(|id| !crate::server::core::providers::availability::is_suspended(id)
                    && owners.get(id).map(String::as_str) == Some(pack.id.as_str())
                    && pack.providers.get(id).copied().unwrap_or(true)).collect();
            super::runtime::set_providers(&pack.id, enabled_ids);
            let mut loaded = Vec::new();
            let mut adapters = Vec::new();
            let mut restored = Vec::new();
            for info in providers {
                let id = info.id.0.clone();
                if crate::server::core::providers::availability::is_suspended(&id) {
                    logging::log("Plugin", &format!("提供商 {id} 已暂停，跳过执行体登记"));
                    continue;
                }
                if owners.get(&id).map(String::as_str) != Some(pack.id.as_str()) {
                    logging::log("Plugin", &format!("提供商 {id} 不归插件包「{}」接管，跳过", pack.id));
                    continue;
                }
                // 逐 provider 的启停（用户可以只关掉包里的一家）
                if !pack.providers.get(&id).copied().unwrap_or(true) {
                    logging::log("Plugin", &format!("提供商 {id} 已被用户停用，跳过"));
                    continue;
                }
                if super::wasm::has_capability(&id, "tasks.v1") {
                    if let Err(error) = super::wasm::tasks::load(&host, &id).await {
                        logging::log("Plugin", &format!("{id} 任务声明无效：{error}"));
                        return Err(format!("{id} 任务声明无效：{error}"));
                    }
                }
                if !info.admin_panels.is_empty() {
                    super::schedules::load(&host, &id).await;
                }
                let kind = plugin_kind(&id);
                if let Some((models, at)) = super::rpc_cache::set_defaults(&id, info.default_models.clone()) {
                    restored.push(format!("{id}（{models} 个，{}）", crate::server::core::providers::catalog_cache::age_text(at)));
                }
                if super::wasm::catalog::enabled(&id) { super::wasm::catalog::rebuild(&id); }
                let mut adapter = RpcAdapter::new(id.clone(), kind, host.clone(), info);
                Box::pin(adapter.load_capabilities()).await;
                adapters.push((id.clone(), Arc::new(adapter)));
                loaded.push(id);
            }
            if !host.ready() { return Err("插件在完成登记前已退出".into()); }
            registry::stage_all(adapters);
            let count = loaded.len();
            super::runtime::set_providers(&pack.id, loaded);
            logging::console_line(
                "Plugin",
                &format!("插件包「{}」v{} 已加载，{} 家提供商可用", pack.id, pack.version, count),
            );
            if !restored.is_empty() {
                logging::log("[Models]", &format!(
                    "📦 已从缓存恢复 {} 份插件模型清单（{}）——刷新成功后覆盖",
                    restored.len(), restored.join("、"),
                ));
            }
            Ok(host)
        }
        Err(reason) => {
            logging::log("Plugin", &format!("插件包「{}」启动失败：{reason}", pack.id));
            Err(reason)
        }
    }
}

/// 只重载空闲的插件包；正在使用旧执行体的请求不能被管理操作回收。
pub async fn reload(store: AccountStore) -> Option<Arc<Host>> {
    let _mutation = super::operations::mutation_guard().await;
    let registry = PackRegistry::load();
    let mut ids = super::runtime::loaded_ids();
    ids.extend(registry.packs.iter().map(|pack| pack.id.clone()));
    ids.sort();
    ids.dedup();
    for id in ids {
        if id == super::script::HOST_ID { continue; }
        let scope = super::switching::ChangeScope::between(&registry, &registry, &id, None);
        let Some(switch) = scope.begin() else {
            logging::log("[Plugin]", &format!("插件包「{id}」仍有任务，未执行重载"));
            continue;
        };
        // 仅重载入口持这一轮票据；不套入已有安装事务，停止/启动失败也不恢复旧来源。
        let _change = super::packages::provenance::begin_scope_change(&scope.packs, &id);
        if let Err(error) = scope.stop().await {
            logging::log("[Plugin]", &error);
            continue;
        }
        switch.clear_adapters();
        if let Err(error) = scope.start(&store).await { logging::log("[Plugin]", &error); }
        drop(switch);
    }
    super::runtime::current()
}

/// 网关监听端口（`ServerState::bootstrap` 时写入一次）。
///
/// ── 为什么走进程级常量而不是把端口透传进来 ────────────────────
/// `spawn_bootstrap` 的调用点在 `ServerState::bootstrap` 里，那里**有**端口；
/// 但把端口加进它的签名会让「插件是可选的」这件事多一条无谓的耦合
/// （没装插件时那几个参数毫无意义）。本仓其它几家的 loopback 端口都是
/// 同一手法（`providers::*::oauth::set_loopback_port`），这里跟随。
static LOOPBACK_PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

/// 记录网关监听端口（重复调用无害）。
pub fn set_loopback_port(port: u16) {
    let _ = LOOPBACK_PORT.set(port);
}

/// 取网关监听端口（未写入时为 `0`，插件据此走「拿不到回调地址」分支）。
pub(crate) fn loopback_port() -> u16 {
    LOOPBACK_PORT.get().copied().unwrap_or(0)
}

/// 插件 provider 的 `ProviderKind` 占位。
///
/// ── 为什么不能干脆去掉 ─────────────────────────────────────
/// `ProviderAdapter::kind()` 的返回类型是枚举，网关里有 370 处按它做穷举
/// 判断。插件家的 id 可能是内置家的（迁移期）也可能是全新的（第三方）。
/// 内置 id 就返回它真正的 kind（这样那些穷举判断仍然正确）；全新 id 没有
/// 对应值，只能给一个占位 —— 调用方**必须**用 `adapter.provider_id()`
/// 而不是 `kind_id(kind())` 来取身份（见 trait 上的说明）。
///
/// 占位选 `WorkBuddy`：它是注册表第一项，`meta()` 的兜底也是它，行为上
/// 「最像没配置」。P6 把 370 处改成字符串比较之后这个方法就消失了。
fn plugin_kind(id: &str) -> ProviderKind {
    crate::server::core::providers::kind_from_id(id).unwrap_or(ProviderKind::WorkBuddy)
}

/// 后台启动（`bootstrap` 用这个）。
///
/// ── 为什么不在调用线程上 await ──────────────────────────────
/// 握手要启动子进程、可能还要做一次目录同步。`bootstrap` 是同步函数，
/// 而它后面还有一串「日志库初始化」之类的启动动作 —— 让它们等一个可选
/// 组件是没道理的。
pub fn spawn(store: AccountStore) {
    super::startup::initialize();
    crate::spawn_task(async move {
        let _guard = super::operations::mutation_guard().await;
        let _ = start(store.clone()).await;
        super::startup::finish_boot();
        super::wasm::tasks::spawn(store);
        super::catalog::spawn();
    });
}


#[cfg(test)]
mod persistent_media_asset_tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn host_media_task_bridge_is_idempotent_scoped_and_recoverable() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("a2a-host-task-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent2api.db");
        let db = crate::server::db::Db::open(&path).unwrap();
        let accounts = AccountStore::with_db(Some(db));

        let request = serde_json::json!({"prompt":"short cinematic clip","duration":8,"aspect_ratio":"16:9"});
        let payload = serde_json::json!({
            "media_kind":"video",
            "request":request,
            "idempotency_key":"client-request-001"
        });
        let created = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &payload).unwrap();
        let task_id = created["task_id"].as_str().unwrap().to_string();
        assert_eq!(created["status"], "queued");
        assert!(created.get("request_json").is_none());
        assert!(created.get("request_digest").is_none());
        assert!(created.get("idempotency_key").is_none());

        let repeated = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &payload).unwrap();
        assert_eq!(repeated["task_id"].as_str(), Some(task_id.as_str()));

        let changed = serde_json::json!({
            "media_kind":"video",
            "request":{"prompt":"different clip","duration":8,"aspect_ratio":"16:9"},
            "idempotency_key":"client-request-001"
        });
        assert!(persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &changed).is_err());
        let changed_kind = serde_json::json!({
            "media_kind":"image",
            "request":request,
            "idempotency_key":"client-request-001"
        });
        assert!(persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &changed_kind).is_err());

        assert!(persistent_media_task_call(&accounts, "muse", "account-b",
            "task.get", &serde_json::json!({"task_id":task_id})).is_err());

        let cancel = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.request_cancel", &serde_json::json!({"task_id":task_id})).unwrap();
        assert_eq!(cancel["status"], "canceled");
        assert_eq!(cancel["cancel_requested"], true);

        let canceled_recoverable = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.list_recoverable", &serde_json::json!({"limit":1,"media_kind":"video"})).unwrap();
        assert_eq!(canceled_recoverable["data"].as_array().map(Vec::len), Some(0));

        let active = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &serde_json::json!({
                "media_kind":"video",
                "request":{"prompt":"active cancellation test","duration":5}
            })).unwrap();
        let active_id = active["task_id"].as_str().unwrap().to_string();
        let active = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.advance", &serde_json::json!({
                "task_id":active_id,
                "revision":active["revision"],
                "status":"processing"
            })).unwrap();
        assert_eq!(active["status"], "processing");
        let active_cancel = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.request_cancel", &serde_json::json!({"task_id":active_id})).unwrap();
        assert_eq!(active_cancel["status"], "cancel_pending");
        assert_eq!(active_cancel["cancel_requested"], true);

        // A provider completion that races cancellation must use the revision it
        // observed before cancellation. The host rejects that stale write and
        // keeps the persisted cancellation intent as the winning transition.
        let stale_completion = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.advance", &serde_json::json!({
                "task_id":active_id,
                "revision":active["revision"],
                "status":"completed",
                "resource_id":"must-not-be-attached"
            }));
        assert!(stale_completion.is_err(), "取消后的旧 revision 不得覆盖终态");
        let after_race = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.get", &serde_json::json!({"task_id":active_id})).unwrap();
        assert_eq!(after_race["status"], "cancel_pending");
        assert_eq!(after_race["cancel_requested"], true);
        assert!(after_race["resource_id"].is_null());

        let recoverable = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.list_recoverable", &serde_json::json!({"limit":1,"media_kind":"video"})).unwrap();
        assert_eq!(recoverable["data"].as_array().map(Vec::len), Some(1));
        assert_eq!(recoverable["data"][0]["task_id"], active_id);
        assert_eq!(recoverable["data"][0]["request"]["prompt"], "active cancellation test");
        let other = persistent_media_task_call(&accounts, "muse", "account-b",
            "task.list_recoverable", &serde_json::json!({"limit":1,"media_kind":"video"})).unwrap();
        assert_eq!(other["data"].as_array().map(Vec::len), Some(0));

        let queued_upload = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.create", &serde_json::json!({
                "media_kind":"video",
                "request":{"prompt":"asset ownership test","duration":5},
            })).unwrap();
        let upload_task_id = queued_upload["task_id"].as_str().unwrap().to_string();
        let processing = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.advance", &serde_json::json!({
                "task_id":upload_task_id,
                "revision":queued_upload["revision"],
                "status":"processing"
            })).unwrap();
        let asset = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.begin", &serde_json::json!({
                "task_id":upload_task_id,
                "kind":"video",
                "mime":"video/mp4"
            })).unwrap();
        assert_eq!(asset["task_id"].as_str(), Some(upload_task_id.as_str()));
        assert_eq!(processing["status"], "processing");

        // Exercise the same host-owned resource bridge used by a provider worker:
        // unsealed resources stay private, malformed chunks cannot advance the offset,
        // and only a successful seal publishes the completed task.
        let resource_id = asset["resource_id"].as_str().unwrap().to_string();
        let hidden_uploads = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.list", &serde_json::json!({"limit":50})).unwrap();
        assert!(hidden_uploads.as_array().unwrap().is_empty(),
            "an uploading resource must not appear in sealed media history");

        let media_bytes: &[u8] = b"fake-provider-video-payload";
        let encoded = base64::engine::general_purpose::STANDARD.encode(media_bytes);
        assert!(persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.append", &serde_json::json!({
                "resource_id":resource_id,
                "offset":1,
                "data":encoded
            })).is_err(), "out-of-order chunks must be rejected");

        assert!(persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.append", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "data":"not-base64!"
            })).is_err(), "invalid base64 must be rejected before persistence");

        let oversized_chunk = vec![b'x'; 48 * 1024 + 1];
        let oversized_encoded = base64::engine::general_purpose::STANDARD.encode(&oversized_chunk);
        assert!(persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.append", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "data":oversized_encoded
            })).is_err(), "chunks larger than 48 KiB must be rejected");

        let encoded = base64::engine::general_purpose::STANDARD.encode(media_bytes);
        let appended = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.append", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "data":encoded
            })).unwrap();
        assert_eq!(appended["next_offset"].as_u64(), Some(media_bytes.len() as u64));

        let sealed = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.seal", &serde_json::json!({"resource_id":resource_id})).unwrap();
        assert_eq!(sealed["state"], "sealed");
        assert_eq!(sealed["byte_length"].as_u64(), Some(media_bytes.len() as u64));
        let published_assets = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.list", &serde_json::json!({"limit":50})).unwrap();
        assert_eq!(published_assets.as_array().unwrap().len(), 1);
        assert_eq!(published_assets[0]["resource_id"], resource_id);

        // A retried seal after a lost response must be idempotent through the
        // actual host bridge: it returns the same durable resource and digest.
        let sealed_retry = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.seal", &serde_json::json!({"resource_id":resource_id})).unwrap();
        assert_eq!(sealed_retry["resource_id"], sealed["resource_id"]);
        assert_eq!(sealed_retry["sha256"], sealed["sha256"]);
        assert_eq!(sealed_retry["byte_length"], sealed["byte_length"]);

        let completed = persistent_media_task_call(&accounts, "muse", "account-a",
            "task.get", &serde_json::json!({"task_id":upload_task_id})).unwrap();
        assert_eq!(completed["status"], "completed");
        assert_eq!(completed["resource_id"], resource_id);

        let downloaded = persistent_media_asset_call(&accounts, "muse", "account-a",
            "media.asset.read", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "length":48
            })).unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(downloaded["data"].as_str().unwrap()).unwrap();
        assert_eq!(decoded, media_bytes);
        assert!(persistent_media_asset_call(&accounts, "muse", "account-b",
            "media.asset.read", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "length":48
            })).is_err());

        // Reopen the SQLite database to verify that the host bridge state and sealed
        // output survive a host restart, not merely an in-memory task object.
        drop(accounts);
        let reopened = AccountStore::with_db(Some(crate::server::db::Db::open(&path).unwrap()));
        let after_restart = persistent_media_task_call(&reopened, "muse", "account-a",
            "task.get", &serde_json::json!({"task_id":upload_task_id})).unwrap();
        assert_eq!(after_restart["status"], "completed");
        assert_eq!(after_restart["resource_id"], resource_id);
        let persisted_asset = persistent_media_asset_call(&reopened, "muse", "account-a",
            "media.asset.read", &serde_json::json!({
                "resource_id":resource_id,
                "offset":0,
                "length":48
            })).unwrap();
        let persisted_bytes = base64::engine::general_purpose::STANDARD
            .decode(persisted_asset["data"].as_str().unwrap()).unwrap();
        assert_eq!(persisted_bytes, media_bytes);

        // Exercise cancellation through the same host bridge before sealing.
        // A late provider output must not publish a resource or complete the task.
        let canceled_upload = persistent_media_task_call(&reopened, "muse", "account-a",
            "task.create", &serde_json::json!({
                "media_kind":"video",
                "request":{"prompt":"output must lose to cancellation","duration":5}
            })).unwrap();
        let canceled_task_id = canceled_upload["task_id"].as_str().unwrap().to_string();
        let canceled_processing = persistent_media_task_call(&reopened, "muse", "account-a",
            "task.advance", &serde_json::json!({
                "task_id":canceled_task_id,
                "revision":canceled_upload["revision"],
                "status":"processing"
            })).unwrap();
        assert_eq!(canceled_processing["status"], "processing");
        let canceled_asset = persistent_media_asset_call(&reopened, "muse", "account-a",
            "media.asset.begin", &serde_json::json!({
                "task_id":canceled_task_id,
                "kind":"video",
                "mime":"video/mp4"
            })).unwrap();
        let canceled_resource_id = canceled_asset["resource_id"].as_str().unwrap().to_string();
        let canceled_append = persistent_media_asset_call(&reopened, "muse", "account-a",
            "media.asset.append", &serde_json::json!({
                "resource_id":canceled_resource_id,
                "offset":0,
                "data":encoded
            })).unwrap();
        assert_eq!(canceled_append["next_offset"].as_u64(), Some(media_bytes.len() as u64));
        let cancel_intent = persistent_media_task_call(&reopened, "muse", "account-a",
            "task.request_cancel", &serde_json::json!({"task_id":canceled_task_id})).unwrap();
        assert_eq!(cancel_intent["status"], "cancel_pending");
        assert_eq!(cancel_intent["cancel_requested"], true);
        assert!(persistent_media_asset_call(&reopened, "muse", "account-a",
            "media.asset.seal", &serde_json::json!({"resource_id":canceled_resource_id})).is_err());
        let canceled_after_late_output = persistent_media_task_call(&reopened, "muse", "account-a",
            "task.get", &serde_json::json!({"task_id":canceled_task_id})).unwrap();
        assert_eq!(canceled_after_late_output["status"], "cancel_pending");
        assert_eq!(canceled_after_late_output["cancel_requested"], true);
        assert!(canceled_after_late_output["resource_id"].is_null());
        let canceled_resource = persistent_media_asset_call(&reopened, "muse", "account-a",
            "media.asset.list", &serde_json::json!({"limit":50})).unwrap();
        assert!(!canceled_resource.as_array().unwrap().iter().any(|asset|
            asset["resource_id"].as_str() == Some(canceled_resource_id.as_str())
                && asset["state"] == "sealed"));

        drop(reopened);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn store_callbacks_authorize_media_rpc_and_keep_ownership_host_bound() {
        crate::test_support::isolated(
            concat!(module_path!(), "::store_callbacks_authorize_media_rpc_and_keep_ownership_host_bound"),
            || {
                crate::test_support::runtime().block_on(async {
                    let nonce = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
                    let dir = std::env::temp_dir().join(format!(
                        "a2a-media-callback-{}-{nonce}", std::process::id()
                    ));
                    std::fs::create_dir_all(&dir).unwrap();
                    let db = crate::server::db::Db::open(&dir.join("agent2api.db")).unwrap();
                    let accounts = AccountStore::with_db(Some(db));
                    let account_a = accounts.plugin_upsert_account(
                        "fake-uid-a", "fake-video", "Fake account",
                        &serde_json::json!({"token":"test-secret"}),
                        &serde_json::json!({"name":"Fake account"}),
                        false,
                    ).unwrap()["id"].as_str().unwrap().to_string();
                    let account_b = accounts.plugin_upsert_account(
                        "fake-uid-b", "other-provider", "Other provider account",
                        &serde_json::json!({"token":"other-secret"}),
                        &serde_json::json!({"name":"Other provider account"}),
                        false,
                    ).unwrap()["id"].as_str().unwrap().to_string();
                    let account_c = accounts.plugin_upsert_account(
                        "fake-uid-c", "fake-video", "Second fake account",
                        &serde_json::json!({"token":"second-secret"}),
                        &serde_json::json!({"name":"Second fake account"}),
                        false,
                    ).unwrap()["id"].as_str().unwrap().to_string();

                    let callbacks = StoreCallbacks::for_providers(
                        accounts.clone(), vec!["fake-video".to_string()]
                    );

                    // Malformed provider-controlled identifiers and error codes are
                    // rejected at the host RPC boundary before the task revision moves.
                    for malformed_key in [serde_json::json!(123), serde_json::json!({"key":"bad"}), serde_json::json!(false)] {
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.create".into(),
                            serde_json::json!({
                                "media_kind":"video",
                                "request":{"prompt":"must not lose idempotency"},
                                "idempotency_key":malformed_key
                            }),
                        ).await;
                        assert!(rejected.is_err(), "non-string idempotency keys must be rejected");
                    }
                    for malformed_key in [" leading", "trailing ", "line\nbreak", "nul\0byte"] {
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.create".into(),
                            serde_json::json!({
                                "media_kind":"video",
                                "request":{"prompt":"malformed idempotency key"},
                                "idempotency_key":malformed_key
                            }),
                        ).await;
                        assert!(rejected.is_err(), "malformed idempotency key text must be rejected");
                    }
                    for malformed_expiry in [
                        serde_json::json!("tomorrow"),
                        serde_json::json!(true),
                        serde_json::json!({"timestamp":123}),
                    ] {
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.create".into(),
                            serde_json::json!({
                                "media_kind":"video",
                                "request":{"prompt":"malformed expiry"},
                                "expires_at":malformed_expiry
                            }),
                        ).await;
                        assert!(rejected.is_err(), "non-integer expiry must be rejected");
                    }
                    let validation_task = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.create".into(),
                        serde_json::json!({
                            "media_kind":"video",
                            "request":{"prompt":"host boundary validation"}
                        }),
                    ).await.unwrap();
                    for bad_id in [" leading", "trailing ", "line\nbreak", "nul\0byte"] {
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.advance".into(),
                            serde_json::json!({
                                "task_id":validation_task["task_id"],
                                "revision":validation_task["revision"],
                                "status":"processing",
                                "upstream_task_id":bad_id
                            }),
                        ).await;
                        assert!(rejected.is_err(), "malformed upstream ID must be rejected");
                    }
                    for bad_code in ["", "bad code", "line\nbreak", "非ASCII"] {
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.advance".into(),
                            serde_json::json!({
                                "task_id":validation_task["task_id"],
                                "revision":validation_task["revision"],
                                "status":"failed",
                                "error_code":bad_code
                            }),
                        ).await;
                        assert!(rejected.is_err(), "malformed error code must be rejected");
                    }
                    for malformed in [
                        serde_json::json!({"upstream_task_id":123}),
                        serde_json::json!({"upstream_task_id":{"id":"bad"}}),
                        serde_json::json!({"resource_id":false}),
                        serde_json::json!({"resource_id":["bad"]}),
                        serde_json::json!({"error_code":500}),
                        serde_json::json!({"error_code":{"code":"bad"}}),
                        serde_json::json!({"error_message":true}),
                    ] {
                        let mut payload = serde_json::json!({
                            "task_id":validation_task["task_id"],
                            "revision":validation_task["revision"],
                            "status":"processing"
                        });
                        for (key, value) in malformed.as_object().unwrap() {
                            payload[key] = value.clone();
                        }
                        let rejected = callbacks.media_task_call(
                            "fake-video".into(), account_a.clone(),
                            "task.advance".into(), payload,
                        ).await;
                        assert!(rejected.is_err(), "wrong JSON field type must be rejected");
                    }
                    let unchanged = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.get".into(),
                        serde_json::json!({"task_id":validation_task["task_id"]}),
                    ).await.unwrap();
                    assert_eq!(unchanged["status"], "queued");
                    assert_eq!(unchanged["revision"], validation_task["revision"]);

                    // A provider cannot call a media operation outside the pack grant.
                    let denied_provider = callbacks.media_task_call(
                        "other-provider".into(), account_b.clone(),
                        "task.create".into(),
                        serde_json::json!({"media_kind":"video","request":{"prompt":"denied"}}),
                    ).await;
                    assert!(denied_provider.is_err(), "包外 provider 必须被拒绝");

                    // A granted provider still cannot claim another provider's account.
                    let denied_account = callbacks.media_task_call(
                        "fake-video".into(), account_b.clone(),
                        "task.create".into(),
                        serde_json::json!({"media_kind":"video","request":{"prompt":"denied"}}),
                    ).await;
                    assert!(denied_account.is_err(), "其他 provider 的账号必须被拒绝");

                    // Cancellation must survive the same StoreCallbacks boundary as
                    // task creation/advancement; a stale provider completion cannot win.
                    let cancel_created = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.create".into(),
                        serde_json::json!({
                            "media_kind":"video",
                            "request":{"prompt":"callback cancellation race"}
                        }),
                    ).await.unwrap();
                    let cancel_processing = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.advance".into(),
                        serde_json::json!({
                            "task_id":cancel_created["task_id"],
                            "revision":cancel_created["revision"],
                            "status":"processing"
                        }),
                    ).await.unwrap();
                    assert_eq!(cancel_processing["status"], "processing");
                    let cancel_pending = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.request_cancel".into(),
                        serde_json::json!({"task_id":cancel_created["task_id"]}),
                    ).await.unwrap();
                    assert_eq!(cancel_pending["status"], "cancel_pending");
                    assert_eq!(cancel_pending["cancel_requested"], true);
                    let stale_completion = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.advance".into(),
                        serde_json::json!({
                            "task_id":cancel_created["task_id"],
                            "revision":cancel_processing["revision"],
                            "status":"completed",
                            "resource_id":"must-not-be-published"
                        }),
                    ).await;
                    assert!(stale_completion.is_err(), "StoreCallbacks 不得接受取消后的旧完成回调");
                    let canceled_state = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.get".into(),
                        serde_json::json!({"task_id":cancel_created["task_id"]}),
                    ).await.unwrap();
                    assert_eq!(canceled_state["status"], "cancel_pending");
                    assert!(canceled_state["resource_id"].is_null());

                    // Race at the final media-asset seal boundary: cancellation may
                    // arrive after the last chunk but before seal() auto-completes the
                    // task. The asset bridge must not publish a canceled task as done.
                    let seal_race_created = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.create".into(),
                        serde_json::json!({
                            "media_kind":"video",
                            "request":{"prompt":"cancel while sealing"}
                        }),
                    ).await.unwrap();
                    let seal_race_processing = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.advance".into(),
                        serde_json::json!({
                            "task_id":seal_race_created["task_id"],
                            "revision":seal_race_created["revision"],
                            "status":"processing"
                        }),
                    ).await.unwrap();
                    let seal_race_asset = callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.begin".into(),
                        serde_json::json!({
                            "task_id":seal_race_created["task_id"],
                            "kind":"video",
                            "mime":"video/mp4"
                        }),
                    ).await.unwrap();
                    let seal_race_resource = seal_race_asset["resource_id"].as_str().unwrap().to_string();
                    let seal_race_bytes = base64::engine::general_purpose::STANDARD.encode(b"fake-video-final-chunk");
                    callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.append".into(),
                        serde_json::json!({
                            "resource_id":seal_race_resource,
                            "offset":0,
                            "data":seal_race_bytes
                        }),
                    ).await.unwrap();
                    let seal_race_cancel = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.request_cancel".into(),
                        serde_json::json!({"task_id":seal_race_created["task_id"]}),
                    ).await.unwrap();
                    assert_eq!(seal_race_cancel["status"], "cancel_pending");
                    let late_seal = callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.seal".into(),
                        serde_json::json!({"resource_id":seal_race_resource}),
                    ).await;
                    assert!(late_seal.is_err(), "取消后的最终资源封存不得完成任务");
                    let seal_race_state = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.get".into(),
                        serde_json::json!({"task_id":seal_race_created["task_id"]}),
                    ).await.unwrap();
                    assert_eq!(seal_race_state["status"], "cancel_pending");
                    assert!(seal_race_state["resource_id"].is_null());
                    callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.advance".into(),
                        serde_json::json!({
                            "task_id":seal_race_created["task_id"],
                            "revision":seal_race_cancel["revision"],
                            "status":"canceled"
                        }),
                    ).await.unwrap();
                    callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.delete".into(),
                        serde_json::json!({"resource_id":seal_race_resource}),
                    ).await.unwrap();
                    assert_eq!(seal_race_processing["status"], "processing");

                    let created = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.create".into(),
                        serde_json::json!({
                            "media_kind":"video",
                            "request":{"prompt":"rpc-shaped fake video"}
                        }),
                    ).await.unwrap();
                    let task_id = created["task_id"].as_str().unwrap().to_string();
                    assert_eq!(created["status"], "queued");

                    let processing = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.advance".into(),
                        serde_json::json!({
                            "task_id":task_id,
                            "revision":created["revision"],
                            "status":"processing"
                        }),
                    ).await.unwrap();
                    assert_eq!(processing["status"], "processing");

                    let asset = callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.begin".into(),
                        serde_json::json!({
                            "task_id":task_id,
                            "kind":"video",
                            "mime":"video/mp4"
                        }),
                    ).await.unwrap();
                    let resource_id = asset["resource_id"].as_str().unwrap().to_string();
                    let bytes = b"rpc-fake-video";
                    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                    callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.append".into(),
                        serde_json::json!({
                            "resource_id":resource_id,
                            "offset":0,
                            "data":encoded
                        }),
                    ).await.unwrap();
                    callbacks.media_asset_call(
                        "fake-video".into(), account_a.clone(),
                        "media.asset.seal".into(),
                        serde_json::json!({"resource_id":resource_id}),
                    ).await.unwrap();

                    let completed = callbacks.media_task_call(
                        "fake-video".into(), account_a.clone(),
                        "task.get".into(),
                        serde_json::json!({"task_id":task_id}),
                    ).await.unwrap();
                    assert_eq!(completed["status"], "completed");
                    assert_eq!(completed["resource_id"], resource_id);

                    let cross_account_read = callbacks.media_asset_call(
                        "fake-video".into(), account_c.clone(),
                        "media.asset.read".into(),
                        serde_json::json!({
                            "resource_id":resource_id,
                            "offset":0,
                            "length":48
                        }),
                    ).await;
                    assert!(cross_account_read.is_err());

                    drop(callbacks);
                    drop(accounts);
                    let _ = std::fs::remove_dir_all(dir);
                });
            },
        );
    }

    #[test]
    fn host_media_asset_bridge_persists_chunks_and_enforces_account_scope() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("a2a-host-media-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent2api.db");
        let db = crate::server::db::Db::open(&path).unwrap();
        let accounts = AccountStore::with_db(Some(db));

        let begun = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.begin",
            &serde_json::json!({"kind":"image","mime":"image/png"})).unwrap();
        let resource_id = begun["resource_id"].as_str().unwrap();
        let bytes = b"durable-image-bytes";
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let appended = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.append",
            &serde_json::json!({"resource_id":resource_id,"offset":0,"data":encoded})).unwrap();
        assert_eq!(appended["next_offset"].as_u64(), Some(bytes.len() as u64));

        let sealed = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.seal",
            &serde_json::json!({"resource_id":resource_id})).unwrap();
        assert_eq!(sealed["state"], "sealed");
        assert_eq!(sealed["byte_length"].as_u64(), Some(bytes.len() as u64));

        let listed = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.list",
            &serde_json::json!({"limit":50})).unwrap();
        assert_eq!(listed.as_array().map(Vec::len), Some(1));
        let other_account = persistent_media_asset_call(&accounts, "muse", "account-b", "media.asset.read",
            &serde_json::json!({"resource_id":resource_id,"offset":0,"length":48})); 
        assert!(other_account.is_err());

        let read = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.read",
            &serde_json::json!({"resource_id":resource_id,"offset":0,"length":48})).unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(read["data"].as_str().unwrap()).unwrap();
        assert_eq!(decoded, bytes);

        let deleted = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.delete",
            &serde_json::json!({"resource_id":resource_id})).unwrap();
        assert_eq!(deleted["deleted"], true);
        let after_delete = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.read",
            &serde_json::json!({"resource_id":resource_id,"offset":0,"length":48}));
        assert!(after_delete.is_err());

        let unfinished = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.begin",
            &serde_json::json!({"kind":"image","mime":"image/jpeg"})).unwrap();
        let unfinished_task = unfinished["task_id"].as_str().unwrap().to_string();
        let cleared = persistent_media_asset_call(&accounts, "muse", "account-a", "media.asset.clear_all",
            &serde_json::json!({})).unwrap();
        assert_eq!(cleared["deleted"].as_u64(), Some(1));
        assert_eq!(cleared["truncated"], false);
        let db = accounts.database().unwrap().clone();
        let task = crate::server::db::provider_media_tasks::Store::new(db)
            .get("muse", "account-a", &unfinished_task).unwrap().unwrap();
        assert_eq!(task.status, crate::server::db::provider_media_tasks::Status::Failed);
        drop(accounts);
        let _ = std::fs::remove_dir_all(dir);
    }
}
