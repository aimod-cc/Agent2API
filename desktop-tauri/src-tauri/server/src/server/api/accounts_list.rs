use axum::{body::Bytes, response::Response};
use serde_json::{json, Value};

use crate::server::{core::accounts_list::{self, AccountListQuery}, errors::management_error, http::{ok_json, query_param}, ServerState};

/// 把运行期熔断状态补到账号公开记录上，避免熔断中的账号在界面里显示为正常而路由一直跳过。
fn decorate_breakers(state: &ServerState, value: &mut Value) {
    let facts = state.upstream().breaker_facts(crate::server::logging::now_ms());
    if facts.is_empty() {
        return;
    }
    fn apply(account: &mut Value, facts: &std::collections::HashMap<String, (i64, u32)>) {
        let Some(id) = account.get("id").and_then(Value::as_str) else { return; };
        if let Some((until, failures)) = facts.get(id) {
            account["breakerUntil"] = json!(*until);
            account["breakerFailures"] = json!(*failures);
        }
    }
    match value {
        Value::Array(accounts) => {
            for account in accounts {
                apply(account, &facts);
            }
        }
        Value::Object(object) => {
            if let Some(accounts) = object.get_mut("accounts").and_then(Value::as_array_mut) {
                for account in accounts {
                    apply(account, &facts);
                }
            } else {
                apply(value, &facts);
            }
        }
        _ => {}
    }
}

pub fn list(state: &ServerState, query: &str) -> Response {
    if query_param(query, "view").as_deref() == Some("index") {
        let expected_icons_rev = query_param(query, "iconsRev").filter(|value| !value.is_empty());
        return crate::server::core::blocking::in_place(|| {
            let mut snapshot = accounts_list::summary(state.store());
            snapshot["accountFeatures"] = super::session::account_features();
            snapshot["providerGroups"] = json!(*crate::server::config::provider_groups_settings());
            let (icons, icons_rev) = crate::server::core::plugin_host::provider_icons_with_rev();
            snapshot["providerIconsRev"] = json!(icons_rev);
            if expected_icons_rev.as_deref() == Some(icons_rev.as_str()) {
                snapshot["providerIconsUnchanged"] = Value::Bool(true);
            } else {
                snapshot["providerIcons"] = icons;
            }
            snapshot["desktopLaunch"] = crate::server::core::plugin_host::wasm::desktop_launch::summaries();
            snapshot["desktopLaunchHost"] = crate::server::core::plugin_host::wasm::desktop_launch::host_status();
            decorate_breakers(state, &mut snapshot);
            ok_json(snapshot)
        });
    }
    let Some(size) = query_param(query, "limit") else {
        return crate::server::core::blocking::in_place(|| {
            let mut accounts = state.store().list_visible_accounts();
            decorate_breakers(state, &mut accounts);
            ok_json(accounts)
        });
    };
    let Ok(size) = size.parse::<usize>() else { return management_error(400, "每页账号数量无效"); };
    if !(1..=200).contains(&size) { return management_error(400, "每页账号数量必须是 1~200"); }
    let offset = match query_param(query, "offset") {
        Some(value) => match value.parse::<usize>() { Ok(value) => value, Err(_) => return management_error(400, "账号分页位置无效") },
        None => 0,
    };
    let filter = AccountListQuery { page_size: size, offset,
        q: query_param(query, "q").unwrap_or_default(),
        providers: query_param(query, "provider").filter(|value| value != "all").into_iter().collect(),
        enabled: query_param(query, "enabled").unwrap_or_default(),
        limit: query_param(query, "limitState").unwrap_or_default(),
        ..Default::default()
    };
    crate::server::core::blocking::in_place(|| {
        let mut page = accounts_list::page(state.store(), &filter, false);
        decorate_breakers(state, &mut page);
        ok_json(page)
    })
}

pub fn query(state: &ServerState, body: &Bytes, ids_only: bool) -> Response {
    let filter = match serde_json::from_slice::<AccountListQuery>(body) {
        Ok(filter) => filter,
        Err(_) => return management_error(400, "账号筛选参数无效"),
    };
    if !(1..=200).contains(&filter.page_size) || filter.q.len() > 4096
        || filter.ids.iter().chain(&filter.providers).chain(&filter.collapsed).any(|id| id.len() > 512) {
        return management_error(400, "账号分页或筛选参数超出范围");
    }
    crate::server::core::blocking::in_place(|| {
        let mut page = accounts_list::page(state.store(), &filter, ids_only);
        decorate_breakers(state, &mut page);
        ok_json(page)
    })
}

pub fn detail(state: &ServerState, id: &str) -> Response {
    match state.store().public_account_by_id(id) {
        Some(mut account) => {
            account["detailsLoaded"] = Value::Bool(true);
            decorate_breakers(state, &mut account);
            ok_json(account)
        }
        None => management_error(404, "账号不存在，请刷新后重试"),
    }
}
