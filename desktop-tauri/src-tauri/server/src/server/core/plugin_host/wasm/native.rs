pub(super) mod chatglm;
pub(crate) use chatglm::{prepare as desktop_import_prepare, confirm as desktop_import_confirm,
    cancel as desktop_import_cancel, status as desktop_import_status, ImportError};

use std::collections::HashSet;
use std::time::Duration;
use agent2api_provider_protocol as proto;
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use super::context::Context;
use crate::server::config;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Helper {
    pub id: String,
    pub operations: Vec<String>,
}

fn grants() -> Value {
    config::with_raw(|raw| raw.get("pluginNativeHelpers").cloned()).flatten().unwrap_or_else(|| json!({}))
}

pub(crate) async fn snapshot(pack_id: Option<&str>) -> Value {
    let registry = super::super::PackRegistry::load();
    let owners = super::super::ownership::owners(&registry);
    let all_grants = grants();
    let mut scoped_grants = serde_json::Map::new();
    let mut requested = Vec::new();
    for pack in registry.packs.iter().filter(|pack| pack_id.is_none_or(|id| pack.id == id)) {
        let options = super::super::host_for_pack(&pack.id).and_then(|host| host.options.wasm.clone())
            .or_else(|| {
                let dir = super::super::install::plugins_dir().join(&pack.id).join(&pack.version);
                let manifest = super::super::install::read_manifest(&dir).ok()?;
                super::manifest::read(&dir, &manifest).ok().flatten()
            });
        if let Some(options) = options {
            let provider = &options.provider;
            if owners.get(provider).map(String::as_str) == Some(pack.id.as_str()) {
                let available = super::super::host_for_provider(provider).is_some_and(|host| host.ready())
                    && super::super::serves_provider(provider);
                for id in &options.manifest.helpers {
                    if super::desktop_credentials::candidate(provider, id).is_some() { continue; }
                    requested.push(json!({ "pack": pack.id, "provider": provider, "id": id,
                        "available": available, "callerDigest": pack.sha256 }));
                }
            }
        }
        if let Some(providers) = all_grants.as_object() {
            for (provider, helpers) in providers {
                let Some(helpers) = helpers.as_object() else { continue };
                for (id, grant) in helpers {
                    if super::desktop_credentials::candidate(provider, id).is_some() { continue; }
                    if grant["callerPack"].as_str() != Some(pack.id.as_str()) { continue; }
                    scoped_grants.entry(provider.clone()).or_insert_with(|| json!({}))[id] = grant.clone();
                    if !requested.iter().any(|item| item["provider"] == *provider && item["id"] == *id) {
                        requested.push(json!({ "pack": pack.id, "provider": provider, "id": id,
                            "available": false, "callerDigest": pack.sha256 }));
                    }
                }
            }
        }
    }
    let wanted: HashSet<String> = requested.iter().filter(|item| item["available"] == true)
        .filter_map(|item| item["id"].as_str().map(str::to_string)).collect();
    let mut sources = Vec::new();
    if !wanted.is_empty() {
        for pack in super::super::list_packs().into_iter().filter(|pack| pack.enabled) {
            let Some(host) = super::super::host_for_pack(&pack.id).filter(|host| host.ready()) else { continue };
            if host.options.wasm.is_some() || host.options.script { continue; }
            let digest = registry.packs.iter().find(|item| item.id == pack.id).map(|item| item.sha256.clone()).unwrap_or_default();
            for provider in pack.providers.iter().filter(|provider| provider.loaded) {
                sources.push((pack.id.clone(), pack.version.clone(), digest.clone(), provider.id.clone(), host.clone()));
            }
        }
    }
    let mut candidates = Vec::new();
    for item in &requested {
        if let (Some(provider),Some(id)) = (item["provider"].as_str(),item["id"].as_str()) {
            if let Some(candidate) = super::desktop_credentials::candidate(provider,id) { candidates.push(candidate); }
        }
    }
    let mut results = stream::iter(sources).map(|(pack, version, digest, provider, host)| async move {
        let result = host.call_coded("native.helpers", json!({ "provider": provider }), Duration::from_secs(5)).await;
        (pack, version, digest, provider, result)
    }).buffer_unordered(4);
    while let Some((pack, version, digest, provider, result)) = results.next().await {
        let Ok(value) = result else { continue };
        let Ok(helpers) = parse(value) else { continue };
        for helper in helpers.into_iter().filter(|helper| wanted.contains(&helper.id)) {
            candidates.push(json!({ "pack": pack, "version": version, "provider": provider,
                "id": helper.id, "operations": helper.operations, "digest": digest }));
        }
    }
    candidates.sort_by_key(|item| format!("{}:{}:{}", item["pack"], item["provider"], item["id"]));
    json!({ "grants": scoped_grants, "requested": requested, "candidates": candidates })
}

fn parse(value: Value) -> Result<Vec<Helper>, proto::WireError> {
    let helpers: Vec<Helper> = serde_json::from_value(value).map_err(|_| super::errors::protocol())?;
    if helpers.len() > 32 || helpers.iter().any(|helper| helper.id.is_empty() || helper.id.len() > 80 || helper.operations.len() > 32
        || helper.operations.is_empty() || helper.operations.iter().any(|operation| operation.is_empty() || operation.len() > 80)) {
        return Err(super::errors::protocol());
    }
    Ok(helpers)
}

pub(crate) async fn grant(provider: &str, helper: &str, selected: &Value, pack_id: Option<&str>) -> Result<bool, String> {
    let _mutation = super::super::operations::mutation_guard().await;
    if provider.is_empty() || helper.is_empty() || provider.len() > 128 || helper.len() > 80 {
        return Err("插件或辅助能力标识无效".into());
    }
    let mut all = grants();
    if !all.is_object() { return Err("原生辅助授权记录无效".into()); }
    if selected.is_null() {
        let grant = &all[provider][helper];
        if grant.is_null() { return Ok(true); }
        if pack_id.is_some_and(|id| grant["callerPack"].as_str() != Some(id)) {
            return Err("不能修改其他插件的原生辅助授权".into());
        }
        all[provider].as_object_mut().ok_or("授权记录无效")?.remove(helper);
    } else {
        let caller = super::super::host_for_provider(provider).filter(|host| host.ready()).ok_or("Wasm 插件未加载")?;
        let options = caller.options.wasm.as_ref().ok_or("只有 Wasm 插件使用原生辅助授权")?;
        if !options.manifest.helpers.iter().any(|id| id == helper) { return Err("插件没有申报该辅助能力".into()); }
        let caller_pack = super::super::provider_pack(provider).ok_or("插件归属不可用")?;
        if pack_id.is_some_and(|id| id != caller_pack) { return Err("不能修改其他插件的原生辅助授权".into()); }
        let available = snapshot(Some(&caller_pack)).await;
        let candidate = available["candidates"].as_array().into_iter().flatten().find(|item|
            item["pack"] == selected["pack"] && item["provider"] == selected["provider"] && item["id"] == helper
                && item["version"] == selected["version"] && item["digest"] == selected["digest"]
                && item["operations"] == selected["operations"])
            .ok_or("原生辅助程序未安装、未启用或不支持此能力")?;
        if !all[provider].is_object() { all[provider] = json!({}); }
        all[provider][helper] = candidate.clone();
        all[provider][helper]["callerPack"] = json!(caller_pack);
        all[provider][helper]["callerDigest"] = json!(super::super::PackRegistry::load().packs.into_iter()
            .find(|pack| pack.id == caller_pack).map(|pack| pack.sha256));
    }
    Ok(config::update_raw_field("pluginNativeHelpers", all))
}

/// 内置辅助能力仅执行主程序固定的受控操作；只要当前提供该商家的插件已就绪并申报对应能力即可直接使用。
pub(super) fn authorized_builtin(provider: &str, helper: &str) -> Result<(), proto::WireError> {
    if super::desktop_credentials::candidate(provider, helper).is_none() {
        return Err(proto::WireError::with_code("当前插件未声明可用的本机辅助能力", "forbidden"));
    }
    if !super::super::serves_provider(provider) || super::super::registry::is_switching(provider) {
        return Err(proto::WireError::with_code("当前插件尚未就绪或已停用", "native_helper_unavailable"));
    }
    let host = super::super::host_for_provider(provider)
        .filter(|host| host.ready())
        .ok_or_else(|| proto::WireError::with_code("当前插件尚未就绪或已停用", "native_helper_unavailable"))?;
    let Some(options) = host.options.wasm.as_ref() else {
        return Err(proto::WireError::with_code("只有 Wasm 插件支持该本机辅助能力", "forbidden"));
    };
    if options.provider != provider
        || !options.allows("native.helpers.v1")
        || !options.manifest.helpers.iter().any(|id| id == helper)
    {
        return Err(proto::WireError::with_code("当前插件未声明所需本机辅助能力", "forbidden"));
    }
    let needs_credentials = helper == super::desktop_credentials::HELPER_RACCOON_REFRESH
        || super::desktop_credentials::refresh::helper(provider) == Some(helper)
        || super::desktop_credentials::helper(provider) == Some(helper);
    if needs_credentials && !options.allows("desktop.credentials.v1") {
        return Err(proto::WireError::with_code("当前插件未声明本机凭据读取能力", "forbidden"));
    }
    Ok(())
}

fn muse_browser_proxy_selection(
    proxy: &Value,
    direct_override: bool,
    system_proxy_when_unset: bool,
    system_intercepts_muse: bool,
) -> Result<(Value, bool, bool), proto::WireError> {
    if system_proxy_when_unset && !direct_override {
        // Match the actual Muse origin against the OS/PAC proxy rules. If it is not
        // intercepted, direct egress is the host-selected route; if it is intercepted,
        // do not pretend the browser can reproduce that route without a trusted handle.
        if system_intercepts_muse {
            return Ok((Value::Null, false, true));
        }
        return Ok((Value::Null, true, false));
    }
    Ok((proxy.clone(), direct_override, false))
}

fn bind_muse_helper_account(
    helper: &str,
    operation: &str,
    payload: &Value,
    host_account: &str,
    host_proxy: &Value,
    proxy_direct_override: bool,
    system_proxy_when_unset: bool,
) -> Result<Value, proto::WireError> {
    let mut bound = payload.clone();
    if helper == "muse.browser.v1"
        && matches!(operation, "runtime.status" | "context.ensure" | "context.dispose" | "context.set_cookies" | "session.verify" | "context.get_cookies" | "chat.send" | "media.generate_image" | "media.generate_video" | "media.cancel_video_generation" | "media.prepare_latest_image" | "media.read_chunk" | "media.clear" | "media.upload_begin" | "media.upload_chunk" | "media.upload_attach" | "media.clear_uploads")
    {
        if host_account.is_empty() {
            return Err(proto::WireError::with_code(
                "当前调用缺少宿主账号绑定，已拒绝创建浏览器上下文",
                "account_binding_missing",
            ));
        }
        let fields = bound.as_object_mut().ok_or_else(|| {
            proto::WireError::with_code("Muse Runtime 账号参数无效", "bad_params")
        })?;
        fields.remove("account_key");
        fields.insert("host_account_id".into(), json!(host_account));
        if operation == "context.ensure" {
            fields.insert("host_proxy".into(), host_proxy.clone());
            fields.insert("host_proxy_direct_override".into(), json!(proxy_direct_override));
            fields.insert("host_system_proxy_when_unset".into(), json!(system_proxy_when_unset));
        }
    }
    Ok(bound)
}

impl Context {
    pub(super) async fn native(&mut self, params: &Value) -> Result<Value, proto::WireError> {
        // Durable media task metadata is owned by the host database. The provider
        // may advance only tasks belonging to this invocation's trusted account.
        if params["helper"] == "agent2api.media-tasks.v1" {
            self.permission("provider.media-tasks.v1")?;
            if self.account.is_empty() {
                return Err(proto::WireError::with_code(
                    "持久化媒体任务需要可信账号上下文",
                    "forbidden",
                ));
            }
            let operation = params["operation"].as_str().unwrap_or("");
            if !matches!(operation,
                "task.create" | "task.get" | "task.advance" |
                "task.request_cancel" | "task.list_recoverable")
                || params.to_string().len() > 128 * 1024
            {
                return Err(proto::WireError::with_code("宿主持久化媒体任务操作或参数无效", "bad_params"));
            }
            let callbacks = self.shared.callbacks.clone();
            return callbacks.media_task_call(
                self.shared.options.provider.clone(),
                self.account.clone(),
                operation.to_string(),
                params.get("payload").cloned().unwrap_or(Value::Null),
            ).await;
        }

        // Persistent media bytes are stored by the host, never by the browser helper.
        // Ownership is taken exclusively from this invocation's trusted context.
        if params["helper"] == "agent2api.media-assets.v1" {
            self.permission("provider.media-assets.v1")?;
            if self.account.is_empty() {
                return Err(proto::WireError::with_code(
                    "持久化媒体资源需要可信账号上下文",
                    "forbidden",
                ));
            }
            let operation = params["operation"].as_str().unwrap_or("");
            if !matches!(operation,
                "media.asset.begin" | "media.asset.append" | "media.asset.seal" |
                "media.asset.list" | "media.asset.read" | "media.asset.delete" |
                "media.asset.clear_all")
                || params.to_string().len() > 128 * 1024
            {
                return Err(proto::WireError::with_code("宿主持久化媒体操作或参数无效", "bad_params"));
            }
            let callbacks = self.shared.callbacks.clone();
            return callbacks.media_asset_call(
                self.shared.options.provider.clone(),
                self.account.clone(),
                operation.to_string(),
                params.get("payload").cloned().unwrap_or(Value::Null),
            ).await;
        }
        self.permission("native.helpers.v1")?;
        if self.shared.options.provider == "raccoon"
            && params["helper"] == super::desktop_credentials::HELPER_RACCOON_REFRESH {
            return super::desktop_credentials::raccoon_refresh(self, params).await;
        }
        if params["helper"] == super::qoder_umid::HELPER {
            return super::qoder_umid::invoke(self, params).await;
        }
        if super::client_device::helper(&self.shared.options.provider).is_some_and(|helper| params["helper"] == helper) {
            return super::client_device::invoke(self, params).await;
        }
        if params["helper"] == super::quwork_device::HELPER {
            return super::quwork_device::invoke(self, params).await;
        }
        if super::desktop_credentials::refresh::helper(&self.shared.options.provider).is_some_and(|helper| params["helper"] == helper) {
            return super::desktop_credentials::refresh::invoke(self, params).await;
        }
        if params["helper"].as_str() == super::desktop_credentials::helper(&self.shared.options.provider) {
            if params["operation"] == "read" && params["payload"].as_object().is_some_and(|fields| fields.is_empty()) {
                return super::desktop_credentials::invoke(self, &json!({})).await;
            }
            if matches!(self.shared.options.provider.as_str(), "autoclaw" | "autoclaw-intl") && params["operation"] == "decrypt" {
                super::desktop_credentials::authorize_decrypt(self, &params["payload"])?;
                let provider = self.shared.options.provider.clone();
                let payload = params["payload"].clone();
                let result = crate::server::core::blocking::run(move || super::desktop_credentials::decrypt(&provider, &payload)).await
                    .map_err(|_| super::desktop_credentials::invalid())?;
                super::desktop_credentials::authorize_decrypt(self, &params["payload"])?;
                return result;
            }
            return Err(proto::WireError::with_code("固定本机导入不支持该操作", "forbidden"));
        }
        let _mutation = super::super::operations::mutation_guard().await;
        let helper = params["helper"].as_str().unwrap_or("");
        let operation = params["operation"].as_str().unwrap_or("");
        if !self.shared.options.manifest.helpers.iter().any(|id| id == helper) || params.to_string().len() > 256 * 1024 {
            return Err(proto::WireError::with_code("原生辅助调用未申报或输入过大", "forbidden"));
        }
        let grant = grants()[&self.shared.options.provider][helper].clone();
        let caller_digest = super::super::provider_pack(&self.shared.options.provider).and_then(|id|
            super::super::PackRegistry::load().packs.into_iter().find(|pack| pack.id == id).map(|pack| pack.sha256));
        if grant["callerPack"].as_str() != super::super::provider_pack(&self.shared.options.provider).as_deref()
            || grant["callerDigest"].as_str() != caller_digest.as_deref() {
            return Err(proto::WireError::with_code("插件归属已变化，需要重新授权", "native_helper_not_authorized"));
        }
        let pack_id = grant["pack"].as_str().ok_or_else(|| proto::WireError::with_code("请先在当前插件的设置中授权原生辅助程序", "native_helper_not_authorized"))?;
        let provider = grant["provider"].as_str().ok_or_else(super::errors::protocol)?;
        let pack = super::super::list_packs().into_iter().find(|pack| pack.id == pack_id && pack.enabled
            && grant["version"].as_str() == Some(pack.version.as_str()))
            .ok_or_else(|| proto::WireError::with_code("原生辅助程序已更新或不可用，需要重新授权", "native_helper_not_authorized"))?;
        let registry = super::super::PackRegistry::load();
        if registry.packs.iter().find(|item| item.id == pack.id)
            .is_none_or(|item| grant["digest"].as_str() != Some(item.sha256.as_str())) {
            return Err(proto::WireError::with_code("辅助程序包内容已变化，需要重新授权", "native_helper_not_authorized"));
        }
        let host = super::super::host_for_pack(pack_id).ok_or_else(|| super::error("原生辅助执行体不可用"))?;
        let lease = host.activity.acquire().ok_or_else(|| super::error("原生辅助程序正在更新"))?;
        if !host.ready() { return Err(super::error("原生辅助程序尚未就绪")); }
        if host.options.wasm.is_some() || host.options.script
            || super::super::provider_pack(provider).as_deref() != Some(pack.id.as_str()) {
            return Err(proto::WireError::with_code("原生辅助授权目标已变化", "forbidden"));
        }
        let declared = parse(host.call_coded("native.helpers", json!({ "provider": provider }), Duration::from_secs(5)).await?)?;
        if !declared.iter().any(|item| item.id == helper && item.operations.iter().any(|item| item == operation))
            || !grant["operations"].as_array().into_iter().flatten().any(|item| item.as_str() == Some(operation)) {
            return Err(proto::WireError::with_code("原生辅助操作未获授权", "forbidden"));
        }
        let _lease = lease;
        drop(_mutation);
        // Muse 浏览器上下文必须绑定宿主本次调用实际选中的账号；不信任 WASM 自报 account_key。
        let (browser_proxy, direct_override, system_proxy_when_unset) =
            if helper == "muse.browser.v1" && operation == "context.ensure" {
                muse_browser_proxy_selection(
                    &self.proxy,
                    self.proxy_direct_override,
                    self.system_proxy_when_unset,
                    self.system_proxy_when_unset
                        && !self.proxy_direct_override
                        && crate::server::core::proxies::system::intercepts("https://muse.ai/"),
                )?
            } else {
                (self.proxy.clone(), self.proxy_direct_override, self.system_proxy_when_unset)
            };
        let helper_payload = bind_muse_helper_account(
            helper, operation, &params["payload"], &self.account, &browser_proxy,
            direct_override, system_proxy_when_unset,
        )?;
        let result = host.call_coded("native.call", json!({ "provider": provider, "caller": self.shared.options.provider,
            "helper": helper, "operation": operation, "payload": helper_payload, "flow": self.flow }), Duration::from_secs(60)).await?;
        if result.to_string().len() > 256 * 1024 { return Err(super::error("原生辅助结果过大")); }
        Ok(result)
    }
}


#[cfg(test)]
mod muse_account_binding_tests {
    use super::*;

    #[test]
    fn muse_context_identity_is_overwritten_by_host_account() {
        let input = json!({
            "account_key": "attacker-selected-account",
            "host_account_id": "attacker-spoofed-host-id",
            "cookies": {"hatch_sess": "secret"}
        });
        let bound = bind_muse_helper_account(
            "muse.browser.v1",
            "context.set_cookies",
            &input,
            "host-account-42",
            &Value::Null,
            false,
            false,
        ).expect("host account should be bound");
        assert_eq!(bound["host_account_id"], "host-account-42");
        assert!(bound.get("account_key").is_none());
        assert_eq!(bound["cookies"]["hatch_sess"], "secret");
        assert!(bind_muse_helper_account(
            "muse.browser.v1",
            "context.ensure",
            &json!({"account_key":"attacker-selected-account"}),
            "",
            &Value::Null,
            false,
            false,
        ).is_err());
    }

    #[test]
    fn muse_session_verification_uses_only_host_selected_account() {
        let input = json!({"account_key":"attacker-account"});
        let bound = bind_muse_helper_account(
            "muse.browser.v1",
            "session.verify",
            &input,
            "verified-host-account",
            &Value::Null,
            false,
            false,
        ).expect("session verification should bind the host account");
        assert_eq!(bound, json!({"host_account_id":"verified-host-account"}));
    }

    #[test]
    fn muse_cookie_readback_is_bound_to_host_selected_account() {
        let bound = bind_muse_helper_account(
            "muse.browser.v1",
            "context.get_cookies",
            &json!({"account_key":"attacker-account"}),
            "trusted-account",
            &Value::Null,
            false,
            false,
        ).expect("Cookie readback should bind the host account");
        assert_eq!(bound, json!({"host_account_id":"trusted-account"}));
    }

    #[test]
    fn muse_chat_helper_is_bound_to_host_selected_account() {
        let bound = bind_muse_helper_account(
            "muse.browser.v1",
            "chat.send",
            &json!({"account_key":"attacker-account","message":"hello"}),
            "trusted-chat-account",
            &Value::Null,
            false,
            false,
        ).expect("chat operation should bind the host account");
        assert_eq!(bound["host_account_id"], "trusted-chat-account");
        assert!(bound.get("account_key").is_none());
        assert_eq!(bound["message"], "hello");
    }

    #[test]
    fn muse_media_resource_operations_are_bound_to_host_account() {
        for operation in [
            "media.generate_image", "media.generate_video", "media.cancel_video_generation", "media.prepare_latest_image", "media.read_chunk", "media.clear",
            "media.upload_begin", "media.upload_chunk", "media.upload_attach", "media.clear_uploads",
        ] {
            let input = if operation == "media.read_chunk" {
                json!({"account_key":"attacker-account","media_id":"media-1","offset":0,"length":1024})
            } else if operation == "media.clear" {
                json!({"account_key":"attacker-account","media_id":"media-1"})
            } else if operation == "media.generate_image" {
                json!({"account_key":"attacker-account","prompt":"draw a blue bird"})
            } else if operation == "media.generate_video" {
                json!({"account_key":"attacker-account","prompt":"a slow ocean wave","duration_seconds":6,"aspect_ratio":"16:9"})
            } else if operation == "media.upload_begin" {
                json!({"account_key":"attacker-account","upload_id":"ref-0","mime":"image/png","size":64})
            } else if operation == "media.upload_chunk" {
                json!({"account_key":"attacker-account","upload_id":"ref-0","offset":0,"data":"AQID"})
            } else if operation == "media.upload_attach" {
                json!({"account_key":"attacker-account","upload_id":"ref-0"})
            } else {
                json!({"account_key":"attacker-account"})
            };
            let bound = bind_muse_helper_account(
                "muse.browser.v1",
                operation,
                &input,
                "trusted-media-account",
                &Value::Null,
                false,
                false,
            ).expect("media operation should bind host account");
            assert_eq!(bound["host_account_id"], "trusted-media-account");
            assert!(bound.get("account_key").is_none());
            assert_eq!(bound["media_id"], input["media_id"]);
            assert_eq!(bound["prompt"], input["prompt"]);
            assert_eq!(bound["upload_id"], input["upload_id"]);
            assert_eq!(bound["mime"], input["mime"]);
            assert_eq!(bound["size"], input["size"]);
            assert_eq!(bound["offset"], input["offset"]);
            assert_eq!(bound["data"], input["data"]);
        }
    }

    #[test]
    fn muse_system_proxy_selection_is_explicit_and_fail_closed() {
        let (proxy, direct, system) =
            muse_browser_proxy_selection(&Value::Null, false, true, false).expect("no system proxy");
        assert!(proxy.is_null());
        assert!(direct);
        assert!(!system);

        let (proxy, direct, system) =
            muse_browser_proxy_selection(&Value::Null, false, true, true).expect("system proxy intercept");
        assert!(proxy.is_null());
        assert!(!direct);
        assert!(system);

        let (proxy, direct, system) =
            muse_browser_proxy_selection(&Value::Null, true, false, true).expect("explicit direct wins");
        assert!(proxy.is_null());
        assert!(direct);
        assert!(!system);
    }

    #[test]
    fn muse_context_ensure_receives_only_host_selected_proxy_metadata() {
        let input = json!({"account_key":"caller-account"});
        let proxy = json!({"protocol":"http","host":"127.0.0.1","port":43210,"username":"ephemeral","password":"secret"});
        let bound = bind_muse_helper_account(
            "muse.browser.v1",
            "context.ensure",
            &input,
            "trusted-account",
            &proxy,
            false,
            false,
        ).expect("host account and proxy should be attached");
        assert_eq!(bound["host_account_id"], "trusted-account");
        assert_eq!(bound["host_proxy"], proxy);
        assert_eq!(bound["host_proxy_direct_override"], false);
        assert_eq!(bound["host_system_proxy_when_unset"], false);
        assert!(bound.get("account_key").is_none());
    }

    #[test]
    fn unrelated_helpers_keep_their_payload_unchanged() {
        let input = json!({"account_key":"caller-value"});
        let bound = bind_muse_helper_account("other.helper", "context.ensure", &input, "", &Value::Null, false, false)
            .expect("unrelated helpers should remain compatible");
        assert_eq!(bound, input);
    }

    use crate::server::core::plugin_host::wasm::{context::{Context, Shared}, manifest};
    use crate::server::core::plugin_host::GatewayCallbacks;
    use agent2api_provider_protocol as proto;
    use std::{future::Future, pin::Pin, sync::{Arc, Mutex}, time::Duration};

    #[derive(Default)]
    struct RecordingMediaCallbacks {
        calls: Mutex<Vec<(String, String, String, Value)>>,
    }

    impl GatewayCallbacks for RecordingMediaCallbacks {
        fn store_get(&self, _: String, _: String) -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn store_list(&self, _: String) -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(json!([])) })
        }
        fn store_update(&self, _: String, _: Value, _: Value) -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn store_mark_limited(&self, _: String, _: String, _: Option<i64>) -> Pin<Box<dyn Future<Output=Result<(), proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(()) })
        }
        fn ledger_get(&self, _: String, _: String) -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn ledger_put(&self, _: String, _: String, _: Value) -> Pin<Box<dyn Future<Output=Result<(), proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(()) })
        }
        fn settings_get(&self, _: String, _: String) -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(json!({})) })
        }
        fn settings_set(&self, _: String, _: String, _: Value) -> Pin<Box<dyn Future<Output=Result<(), proto::WireError>> + Send + '_>> {
            Box::pin(async { Ok(()) })
        }
        fn log(&self, _: String, _: String) {}
        fn notify(&self, _: String, _: Value) {}
        fn media_task_call(&self, provider: String, account: String, operation: String, payload: Value)
            -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push((provider, account, operation, payload));
                Ok(json!({"accepted":true}))
            })
        }
        fn media_asset_call(&self, provider: String, account: String, operation: String, payload: Value)
            -> Pin<Box<dyn Future<Output=Result<Value, proto::WireError>> + Send + '_>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push((provider, account, operation, payload));
                Ok(json!({"accepted":true}))
            })
        }
    }

    fn media_context(callbacks: Arc<RecordingMediaCallbacks>, requires: &[&str]) -> Context {
        media_context_for_account(callbacks, requires, "trusted-account")
    }

    fn media_context_for_account(
        callbacks: Arc<RecordingMediaCallbacks>,
        requires: &[&str],
        account: &str,
    ) -> Context {
        let shared = Shared::new(manifest::test_options("muse", requires), callbacks);
        Context::new(shared, &json!({"account":account}), None,
            tokio::time::Instant::now() + Duration::from_secs(5))
    }

    // Minimal real Wasm module: it imports only the documented Host call/read ABI,
    // forwards the invocation envelope to the Host, and returns the Host reply.
    // Kept as raw bytes so the test does not add a WAT parser to production or dev dependencies.
    const WASM_NATIVE_CALL_FIXTURE: &[u8] = &[
        0,97,115,109,1,0,0,0,
        1,28,5,96,2,127,127,1,127,96,2,127,127,1,127,96,0,1,127,96,1,127,1,127,96,2,127,127,1,126,
        2,35,2,9,97,103,101,110,116,50,97,112,105,4,99,97,108,108,0,0,9,97,103,101,110,116,50,97,112,105,4,114,101,97,100,0,1,
        3,5,4,2,2,3,4,
        5,3,1,0,2,
        7,71,5,6,109,101,109,111,114,121,2,0,15,97,50,97,95,97,98,105,95,118,101,114,115,105,111,110,0,2,
        17,97,50,97,95,109,101,115,115,97,103,101,95,108,105,109,105,116,0,3,
        9,97,50,97,95,97,108,108,111,99,0,4,8,97,50,97,95,99,97,108,108,0,5,
        10,54,4,4,0,65,1,11,6,0,65,128,128,8,11,5,0,65,128,8,11,
        34,1,1,127,32,0,32,1,16,0,26,65,128,192,0,65,128,32,16,1,33,2,32,2,173,66,32,134,65,128,192,0,173,132,11,
    ];

    #[test]
    fn wasmtime_fake_provider_executes_sqlite_media_task_and_asset_lifecycle() {
        crate::test_support::isolated(
            concat!(module_path!(), "::wasmtime_fake_provider_executes_sqlite_media_task_and_asset_lifecycle"),
            || {
                crate::test_support::runtime().block_on(async {
        use super::super::runtime::Runtime;
        use crate::server::core::account_store::AccountStore;
        use crate::server::core::plugin_host::bootstrap::StoreCallbacks;
        use base64::Engine as _;

        let directory = tempfile::tempdir().expect("temporary Wasm and SQLite directory");
        let accounts = AccountStore::with_db(Some(
            crate::server::db::Db::open(&directory.path().join("agent2api.db"))
                .expect("open test SQLite database"),
        ));
        let account = accounts.plugin_upsert_account(
            "wasmtime-fake-uid",
            "muse",
            "Wasmtime fake account",
            &json!({"token":"test-only-secret"}),
            &json!({"name":"Wasmtime fake account"}),
            false,
        ).expect("create fake Muse account")["id"]
            .as_str().expect("fake account ID").to_string();

        let callbacks = Arc::new(StoreCallbacks::for_providers(
            accounts.clone(),
            vec!["muse".to_string()],
        ));
        let shared = Shared::new(
            manifest::test_options(
                "muse",
                &["accounts.cas.v1", "native.helpers.v1", "provider.media-tasks.v1", "provider.media-assets.v1"],
            ),
            callbacks,
        );
        let wasm_path = directory.path().join("fake-provider.wasm");
        std::fs::write(&wasm_path, WASM_NATIVE_CALL_FIXTURE).expect("write Wasm fixture");
        let runtime = Runtime::load(wasm_path, shared)
            .await
            .expect("load actual Wasmtime fixture");

        let task = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.create",
                "payload":{
                    "media_kind":"video",
                    "request":{"prompt":"Wasmtime fake provider video"}
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should create a durable media task");
        let task = task.get("result").cloned().unwrap_or(task);
        assert_eq!(task["status"], "queued");
        let task_id = task["task_id"].as_str().expect("durable task ID").to_string();

        let processing = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.advance",
                "payload":{
                    "task_id":task_id,
                    "revision":task["revision"],
                    "status":"processing"
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should advance durable task");
        let processing = processing.get("result").cloned().unwrap_or(processing);
        assert_eq!(processing["status"], "processing");

        let asset = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.begin",
                "payload":{"task_id":task_id,"kind":"video","mime":"video/mp4"}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should create a host-owned media asset");
        let asset = asset.get("result").cloned().unwrap_or(asset);
        let resource_id = asset["resource_id"].as_str().expect("host resource ID").to_string();

        let video_bytes = b"\0\0\0\x18ftypisom-wasmtime-fake-provider";
        let encoded = base64::engine::general_purpose::STANDARD.encode(video_bytes);
        let appended = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.append",
                "payload":{"resource_id":resource_id,"offset":0,"data":encoded}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should append a media chunk");
        let appended = appended.get("result").cloned().unwrap_or(appended);
        assert_eq!(appended["next_offset"].as_u64(), Some(video_bytes.len() as u64));

        let sealed = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.seal",
                "payload":{"resource_id":resource_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should seal the media asset");
        let sealed = sealed.get("result").cloned().unwrap_or(sealed);
        assert_eq!(sealed["state"], "sealed");

        let completed = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.get",
                "payload":{"task_id":task_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should read the completed durable task");
        let completed = completed.get("result").cloned().unwrap_or(completed);
        assert_eq!(completed["status"], "completed");
        assert_eq!(completed["resource_id"], resource_id);

        let downloaded = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.read",
                "payload":{"resource_id":resource_id,"offset":0,"length":1024}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should read the sealed host-owned asset");
        let downloaded = downloaded.get("result").cloned().unwrap_or(downloaded);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(downloaded["data"].as_str().expect("encoded media bytes"))
            .expect("decode returned media bytes");
        assert_eq!(decoded, video_bytes);

        let unscoped = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":"",
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.create",
                "payload":{
                    "media_kind":"video",
                    "request":{"prompt":"must be rejected without account scope"}
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("guest ABI should return a structured host error");
        assert!(unscoped.get("error").is_some(), "Wasm media calls without a trusted account must fail closed");

        // A second task exercises cancellation through the real Wasmtime guest ABI.
        let canceled = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.create",
                "payload":{
                    "media_kind":"video",
                    "request":{"prompt":"Wasmtime cancellation race"}
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should create a second durable task");
        let canceled = canceled.get("result").cloned().unwrap_or(canceled);
        let canceled_task_id = canceled["task_id"].as_str().expect("second task ID").to_string();
        let canceled_processing = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.advance",
                "payload":{
                    "task_id":canceled_task_id,
                    "revision":canceled["revision"],
                    "status":"processing"
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("second task should enter processing");
        let canceled_processing = canceled_processing.get("result").cloned().unwrap_or(canceled_processing);
        let pending_asset = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.begin",
                "payload":{"task_id":canceled_task_id,"kind":"video","mime":"video/mp4"}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("second task should begin a host-owned asset");
        let pending_asset = pending_asset.get("result").cloned().unwrap_or(pending_asset);
        let pending_resource_id = pending_asset["resource_id"].as_str()
            .expect("second resource ID").to_string();
        let partial_video = b"\0\0\0\x18ftypisom-cancel-race";
        let partial_encoded = base64::engine::general_purpose::STANDARD.encode(partial_video);
        runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.append",
                "payload":{"resource_id":pending_resource_id,"offset":0,"data":partial_encoded}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("second task should append a partial video chunk");
        let cancellation = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.request_cancel",
                "payload":{"task_id":canceled_task_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("Wasm guest should persist cancellation intent");
        let cancellation = cancellation.get("result").cloned().unwrap_or(cancellation);
        assert_eq!(cancellation["status"], "cancel_pending");
        assert!(cancellation["cancel_requested"].as_bool().unwrap_or(false));
        assert!(pending_asset["resource_id"].is_string());
        assert!(canceled_processing["status"] == "processing");

        let rejected_seal = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.seal",
                "payload":{"resource_id":pending_resource_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("guest ABI should return a structured host error");
        assert!(rejected_seal.get("error").is_some(), "cancellation intent must prevent publishing a late video");
        let still_cancel_pending = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.get",
                "payload":{"task_id":canceled_task_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("canceled task remains queryable");
        let still_cancel_pending = still_cancel_pending.get("result").cloned().unwrap_or(still_cancel_pending);
        let still_cancel_pending = still_cancel_pending.get("result").cloned().unwrap_or(still_cancel_pending);
        assert_eq!(still_cancel_pending["status"], "cancel_pending");
        assert!(still_cancel_pending["resource_id"].is_null());
        let rejected_download = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-assets.v1",
                "operation":"media.asset.read",
                "payload":{"resource_id":pending_resource_id,"offset":0,"length":1024}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("guest ABI should return a structured host error");
        assert!(rejected_download.get("error").is_some(), "unsealed canceled output must not be downloadable");

        // A provider confirms that the account-scoped stop completed. The terminal
        // transition must pass through the same Wasmtime guest ABI and host CAS.
        let confirmed_cancel = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.advance",
                "payload":{
                    "task_id":canceled_task_id,
                    "revision":cancellation["revision"],
                    "status":"canceled",
                    "error_code":"canceled",
                    "error_message":"Muse confirmed the stop"
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("provider stop confirmation should reach the host task store");
        let confirmed_cancel = confirmed_cancel.get("result").cloned().unwrap_or(confirmed_cancel);
        assert_eq!(confirmed_cancel["status"], "canceled");
        assert!(confirmed_cancel["cancel_requested"].as_bool().unwrap_or(false));

        // A late completion carrying the pre-cancel revision must never resurrect
        // the task or publish the discarded asset.
        let rejected_late_completion = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.advance",
                "payload":{
                    "task_id":canceled_task_id,
                    "revision":canceled_processing["revision"],
                    "status":"completed",
                    "resource_id":pending_resource_id
                }
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("stale provider completion should return a structured host error");
        assert!(rejected_late_completion.get("error").is_some(),
            "a stale completion must not override confirmed cancellation");
        let terminal = runtime.invoke(
            "native.call",
            json!({
                "provider":"muse",
                "account":account,
                "helper":"agent2api.media-tasks.v1",
                "operation":"task.get",
                "payload":{"task_id":canceled_task_id}
            }),
            Duration::from_secs(5),
            None,
        ).await.expect("terminal canceled task remains queryable");
        let terminal = terminal.get("result").cloned().unwrap_or(terminal);
        assert_eq!(terminal["status"], "canceled");
        assert!(terminal["resource_id"].is_null());
                });
            },
        );
    }

    #[tokio::test]
    async fn wasm_native_media_task_bridge_uses_trusted_provider_and_account_scope() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut context = media_context(callbacks.clone(), &["provider.media-tasks.v1"]);
        let result = context.native(&json!({
            "helper":"agent2api.media-tasks.v1",
            "operation":"task.create",
            "payload":{"provider":"attacker-provider","account":"attacker-account","task_id":"fake-1"}
        })).await.expect("authorized task bridge call");
        assert_eq!(result["accepted"], true);
        let calls = callbacks.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "muse");
        assert_eq!(calls[0].1, "trusted-account");
        assert_eq!(calls[0].2, "task.create");
        assert_eq!(calls[0].3["task_id"], "fake-1");
    }

    #[tokio::test]
    async fn wasm_native_media_asset_bridge_uses_trusted_provider_and_account_scope() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut context = media_context(callbacks.clone(), &["provider.media-assets.v1"]);
        let result = context.native(&json!({
            "helper":"agent2api.media-assets.v1",
            "operation":"media.asset.begin",
            "payload":{"provider":"attacker-provider","account":"attacker-account","resource_id":"asset-1"}
        })).await.expect("authorized asset bridge call");
        assert_eq!(result["accepted"], true);
        let calls = callbacks.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "muse");
        assert_eq!(calls[0].1, "trusted-account");
        assert_eq!(calls[0].2, "media.asset.begin");
        assert_eq!(calls[0].3["resource_id"], "asset-1");
    }

    #[tokio::test]
    async fn wasm_native_media_bridges_fail_closed_without_capability_or_for_unknown_operation() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut no_task_permission = media_context(callbacks.clone(), &[]);
        assert!(no_task_permission.native(&json!({
            "helper":"agent2api.media-tasks.v1","operation":"task.create","payload":{}
        })).await.is_err());

        let mut unknown_task_operation = media_context(callbacks.clone(), &["provider.media-tasks.v1"]);
        assert!(unknown_task_operation.native(&json!({
            "helper":"agent2api.media-tasks.v1","operation":"task.delete","payload":{}
        })).await.is_err());

        let mut unknown_asset_operation = media_context(callbacks.clone(), &["provider.media-assets.v1"]);
        assert!(unknown_asset_operation.native(&json!({
            "helper":"agent2api.media-assets.v1","operation":"media.asset.export","payload":{}
        })).await.is_err());

        assert!(callbacks.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wasm_native_media_bridges_require_trusted_account_context() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut task_context = media_context_for_account(
            callbacks.clone(), &["provider.media-tasks.v1"], "",
        );
        assert!(task_context.native(&json!({
            "helper":"agent2api.media-tasks.v1",
            "operation":"task.create",
            "payload":{"task_id":"unscoped-task"}
        })).await.is_err());

        let mut asset_context = media_context_for_account(
            callbacks.clone(), &["provider.media-assets.v1"], "",
        );
        assert!(asset_context.native(&json!({
            "helper":"agent2api.media-assets.v1",
            "operation":"media.asset.begin",
            "payload":{"resource_id":"unscoped-resource"}
        })).await.is_err());

        assert!(callbacks.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wasm_native_media_bridges_do_not_cross_grant_task_and_asset_capabilities() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut task_only = media_context(callbacks.clone(), &["provider.media-tasks.v1"]);
        assert!(task_only.native(&json!({
            "helper":"agent2api.media-assets.v1",
            "operation":"media.asset.begin",
            "payload":{}
        })).await.is_err());

        let mut asset_only = media_context(callbacks.clone(), &["provider.media-assets.v1"]);
        assert!(asset_only.native(&json!({
            "helper":"agent2api.media-tasks.v1",
            "operation":"task.create",
            "payload":{}
        })).await.is_err());

        assert!(callbacks.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wasm_native_media_bridge_rejects_oversized_payload_before_callback() {
        let callbacks = Arc::new(RecordingMediaCallbacks::default());
        let mut context = media_context(callbacks.clone(), &["provider.media-tasks.v1"]);
        let oversized = "x".repeat(128 * 1024);
        assert!(context.native(&json!({
            "helper":"agent2api.media-tasks.v1",
            "operation":"task.create",
            "payload":{"large":oversized}
        })).await.is_err());
        assert!(callbacks.calls.lock().unwrap().is_empty());
    }

}
