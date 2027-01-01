//! 自定义提供商的目录、转发接线与余额查询。

use serde_json::Value;

use crate::server::core::account_store::AccountStore;
use crate::server::core::custom_providers;
use crate::server::core::key_scope::{self, KeyScope};
use crate::server::core::models::{list_item, model_id};

/// 余额查询：十种方案（sub2api / NewAPI / DeepSeek / OpenCode Go / 商汤日日新 /
/// 智谱 / 智谱 Coding / 智谱 z.ai 国际 / 智谱 Coding z.ai 国际 / Kimi Code 订阅）的编排。方案由提供商记录的 `balanceScheme` 决定
/// （预置卡写入），查询凭证按账号存（`balanceQuery`）—— 详见各文件模块头。
pub mod balance;
/// 余额方案的上游响应解析（纯函数；与 `balance` 的请求链路分开，
/// 便于对照移植来源逐字段读）
pub mod balance_parse;
/// NewAPI 账户余额、站点显示口径与订阅额度的解析和汇总
pub mod balance_new_api;
/// 智谱 / z.ai Coding 套餐余量（`/api/monitor/usage/quota/limit`）解析
pub mod balance_zhipu_coding;
/// Kimi Code 订阅用量（`/coding/v1/usages`）解析
pub mod balance_kimi_code;
/// OpenRouter 账户余额（`/api/v1/credits`）与单密钥限额（`/api/v1/key`）解析
pub mod balance_openrouter;
mod quota;
pub mod emulation;
pub mod forward;
/// 商汤日日新的账号密码登录（OAuth2 + PKCE 换控制台 JWT），只服务余额查询
pub mod sensenova_auth;

pub(crate) fn catalog_providers(store: &AccountStore) -> Vec<(String, Vec<Value>)> {
    let accounts = store.routing_snapshot();
    custom_providers::list().into_iter().filter_map(|provider| {
        let id = provider.get("id")?.as_str()?.to_string();
        if !accounts.available_providers.contains(&id) { return None; }
        let models = custom_providers::public_models(&provider);
        (!models.is_empty()).then_some((id, models))
    }).collect()
}

pub fn models_response_with_provider(
    store: &AccountStore,
    scope: Option<&KeyScope>,
    claimed: &mut std::collections::HashSet<String>,
) -> Vec<(String, Value)> {
    let allowed_account_providers: Option<std::collections::HashSet<String>> =
        scope.filter(|scope| scope.restricts_accounts()).map(|scope| {
            store
                .routing_snapshot()
                .accounts
                .iter()
                .filter(|account| account.get("enabled") != Some(&Value::Bool(false)))
                .filter(|account| {
                    crate::server::core::routing::account_id(account)
                        .is_some_and(|id| scope.allows_account(id))
                })
                .map(|account| {
                    crate::server::core::routing::provider_of(account).to_ascii_lowercase()
                })
                .collect()
        });
    let mut out = Vec::new();
    for (provider, models) in catalog_providers(store) {
        if !key_scope::allows_provider(scope, &provider) { continue; }
        if allowed_account_providers
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&provider.to_ascii_lowercase()))
        {
            continue;
        }
        for model in models {
            let id = model_id(&model);
            if key_scope::allows_model(scope, &id) && claimed.insert(id.to_lowercase()) {
                out.push((provider.clone(), list_item(&model, &provider)));
            }
        }
    }
    out
}

pub fn append_models_response(store: &AccountStore, scope: Option<&KeyScope>, data: &mut Vec<Value>) {
    let mut claimed: std::collections::HashSet<_> = data.iter()
        .map(|item| model_id(item).to_lowercase()).collect();
    for (_, item) in models_response_with_provider(store, scope, &mut claimed) {
        data.push(item);
    }
}
