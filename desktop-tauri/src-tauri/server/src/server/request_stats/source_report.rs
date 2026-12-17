use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::record::{bound_client_ip_accum, bound_model_accum, DailyEntry, ModelAccum, RequestEntry};
use super::source::{ApiKeyAccum, ApiKeyIdentity, ClientAccum, ClientIpAccum, UsageAccum};
use super::report::{model_breakdown_json, model_stat_key, push_model_accum, safe_rate};

pub(super) fn request_usage(item: &RequestEntry) -> UsageAccum {
    let cost_usd = item.cost_usd.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
    let unpriced_requests = i64::from(item.has_billable_tokens() && item.cost_usd.is_none());
    UsageAccum {
        requests: 1,
        successful: i64::from(item.is_success()),
        tokens: item.total_tokens,
        prompt_tokens: item.prompt_tokens,
        completion_tokens: item.completion_tokens,
        cache_read_tokens: item.cache_read_tokens,
        token_details_requests: 1,
        last_used_at: Some(item.ts),
        cost_usd,
        unpriced_requests,
    }
}

pub(super) fn merge_client(list: &mut Vec<ClientAccum>, client: &str, label: &str, usage: &UsageAccum) {
    merge_client_with_models(list, client, label, usage, &[]);
}

pub(super) fn merge_client_with_models(
    list: &mut Vec<ClientAccum>,
    client: &str,
    label: &str,
    usage: &UsageAccum,
    models: &[ModelAccum],
) {
    if let Some(item) = list.iter_mut().find(|item| item.client == client) {
        if !label.is_empty() && usage.last_used_at >= item.usage.last_used_at {
            item.label = label.into();
        }
        item.usage.merge(usage);
        for model in models {
            push_model_accum(
                &mut item.models,
                &model.model,
                model.tokens,
                model.requests,
                model.cost_usd,
                model.unpriced_requests,
            );
        }
    } else {
        list.push(ClientAccum {
            client: client.to_string(),
            label: label.into(),
            usage: usage.clone(),
            models: models.to_vec(),
        });
    }
}

pub(super) fn merge_client_ip(list: &mut Vec<ClientIpAccum>, ip: &str, usage: &UsageAccum) {
    if let Some(item) = list.iter_mut().find(|item| item.ip == ip) {
        item.usage.merge(usage);
    } else {
        list.push(ClientIpAccum {
            ip: ip.to_string(),
            usage: usage.clone(),
        });
    }
}

pub(super) fn merge_key<'a>(
    list: &'a mut Vec<ApiKeyAccum>,
    incoming: &ApiKeyAccum,
) -> &'a mut ApiKeyAccum {
    if let Some(index) = list.iter().position(|item| {
        item.identity.id == incoming.identity.id && item.identity.source == incoming.identity.source
    }) {
        let item = &mut list[index];
        if incoming.usage.last_used_at >= item.usage.last_used_at && !incoming.identity.name.is_empty() {
            item.identity.name = incoming.identity.name.clone();
        }
        item.usage.merge(&incoming.usage);
        for client in &incoming.clients {
            merge_client(&mut item.clients, &client.client, &client.label, &client.usage);
        }
        for model in &incoming.models {
            push_model_accum(
                &mut item.models,
                &model.model,
                model.tokens,
                model.requests,
                model.cost_usd,
                model.unpriced_requests,
            );
        }
        item
    } else {
        list.push(incoming.clone());
        list.last_mut().expect("刚插入的元素必然存在")
    }
}

pub(super) fn fold_sources(day: &mut DailyEntry, item: &RequestEntry) {
    let usage = request_usage(item);
    let item_cost = usage.cost_usd;
    let item_unpriced = usage.unpriced_requests;
    let label = item.source.recorded_client_name();
    let model = ModelAccum {
        model: model_stat_key(&item.model, &item.upstream_model).to_string(),
        requests: 1,
        tokens: item.total_tokens,
        cost_usd: item_cost,
        unpriced_requests: item_unpriced,
    };
    merge_client_with_models(
        &mut day.client_stats,
        &item.source.client,
        label,
        &usage,
        std::slice::from_ref(&model),
    );
    merge_client_ip(&mut day.client_ip_stats, &item.source.client_ip, &usage);
    merge_key(&mut day.api_key_stats, &ApiKeyAccum {
        identity: item.source.api_key.clone(),
        usage: usage.clone(),
        clients: vec![ClientAccum {
            client: item.source.client.clone(),
            label: label.into(),
            usage,
            models: Vec::new(),
        }],
        models: vec![model],
    });
}

pub(super) fn client_label(client: &str) -> &str {
    match client {
        "" => "未记录客户端",
        "other" => "其它",
        "model_test" => "模型测试",
        "assistant" => "AI 助手",
        "assistant_images" => "助手图片工具",
        "assistant_title" => "助手标题总结",
        "checkin_keepalive" => "日活保活",
        "image-generation" => "图片生成 MCP",
        _ => client,
    }
}

pub(super) fn key_label(identity: &ApiKeyIdentity) -> String {
    match identity.source.as_str() {
        "none" => "免鉴权调用".to_string(),
        "env" => "环境变量 Key".to_string(),
        "local_direct" => "本机直连".to_string(),
        "key" if !identity.name.is_empty() => identity.name.clone(),
        "key" => identity.id.clone(),
        _ => "历史未记录 Key".to_string(),
    }
}

pub(super) fn usage_json(usage: &UsageAccum) -> Value {
    let details = usage.token_details_requests >= usage.requests
        && (usage.tokens == 0 || usage.token_details_requests > 0);
    json!({
        "requests": usage.requests,
        "success": usage.successful,
        "failures": (usage.requests - usage.successful).max(0),
        "successRate": if usage.requests > 0 { Some(usage.successful as f64 / usage.requests as f64) } else { None },
        "totalTokens": usage.tokens,
        "promptTokens": if details { Some(usage.prompt_tokens) } else { None },
        "completionTokens": if details { Some(usage.completion_tokens) } else { None },
        "cacheReadTokens": if details { Some(usage.cache_read_tokens) } else { None },
        "cacheRate": if details && usage.prompt_tokens > 0 { Some(safe_rate(usage.cache_read_tokens, usage.prompt_tokens)) } else { None },
        "tokenDetailsComplete": details,
        "lastUsedAt": usage.last_used_at,
        "costUsd": usage.cost_usd,
        "unpricedRequests": usage.unpriced_requests,
    })
}

pub(super) fn build_clients(list: &[ClientAccum]) -> Vec<Value> {
    let mut rows: Vec<_> = list.iter().filter(|item| item.usage.requests > 0 || item.usage.tokens > 0).collect();
    rows.sort_by(|left, right| right.usage.tokens.cmp(&left.usage.tokens)
        .then(right.usage.requests.cmp(&left.usage.requests)).then(left.client.cmp(&right.client)));
    rows.into_iter().map(|item| {
        let mut row = usage_json(&item.usage);
        if let Some(object) = row.as_object_mut() {
            object.insert("id".to_string(), json!(item.client));
            object.insert("label".to_string(), json!(crate::server::core::client::display_name(
                &item.client, if item.label.is_empty() { client_label(&item.client) } else { &item.label },
            )));
        }
        row
    }).collect()
}

fn build_keys(list: &[ApiKeyAccum]) -> Vec<Value> {
    let mut rows: Vec<_> = list.iter().filter(|item| item.usage.requests > 0 || item.usage.tokens > 0).collect();
    rows.sort_by(|left, right| right.usage.tokens.cmp(&left.usage.tokens)
        .then(right.usage.requests.cmp(&left.usage.requests))
        .then(left.identity.filter_value().cmp(&right.identity.filter_value())));
    rows.into_iter().map(|item| {
        let mut row = usage_json(&item.usage);
        if let Some(object) = row.as_object_mut() {
            object.insert("id".to_string(), json!(item.identity.id));
            object.insert("label".to_string(), json!(key_label(&item.identity)));
            object.insert("source".to_string(), json!(item.identity.source));
            object.insert("filterValue".to_string(), json!(item.identity.filter_value()));
        }
        row
    }).collect()
}

fn remainder(day: &DailyEntry, usages: impl Iterator<Item = UsageAccum>) -> UsageAccum {
    let mut covered = UsageAccum::default();
    for usage in usages { covered.merge(&usage); }
    UsageAccum {
        requests: (day.requests - covered.requests).max(0),
        successful: (day.successful - covered.successful).max(0),
        tokens: (day.tokens - covered.tokens).max(0),
        cost_usd: (day.cost_usd - covered.cost_usd).max(0.0),
        unpriced_requests: (day.unpriced_requests - covered.unpriced_requests).max(0),
        ..Default::default()
    }
}

pub(super) fn day_sources(day: &DailyEntry) -> (Vec<ClientAccum>, Vec<ApiKeyAccum>) {
    let mut clients = day.client_stats.clone();
    let missing = remainder(day, clients.iter().map(|item| item.usage.clone()));
    merge_client(&mut clients, "", "", &missing);
    let mut keys = day.api_key_stats.clone();
    let missing = remainder(day, keys.iter().map(|item| item.usage.clone()));
    merge_key(&mut keys, &ApiKeyAccum { usage: missing, ..Default::default() });
    (clients, keys)
}

pub(super) fn day_client_ips(day: &DailyEntry) -> Vec<ClientIpAccum> {
    let mut ips = day.client_ip_stats.clone();
    let missing = remainder(day, ips.iter().map(|item| item.usage.clone()));
    if missing.requests > 0 || missing.tokens > 0 {
        merge_client_ip(&mut ips, "", &missing);
    }
    ips
}

pub(super) fn source_totals(
    daily: &BTreeMap<String, DailyEntry>,
    start: &str,
    end: &str,
) -> (Vec<ClientAccum>, Vec<ClientIpAccum>, Vec<ApiKeyAccum>) {
    let mut clients = Vec::new();
    let mut client_ips = Vec::new();
    let mut keys = Vec::new();
    for (_, day) in daily.range(start.to_string()..=end.to_string()) {
        let (day_clients, day_keys) = day_sources(day);
        for client in day_clients {
            merge_client_with_models(
                &mut clients,
                &client.client,
                &client.label,
                &client.usage,
                &client.models,
            );
        }
        for ip in day_client_ips(day) {
            merge_client_ip(&mut client_ips, &ip.ip, &ip.usage);
        }
        for key in day_keys {
            merge_key(&mut keys, &key);
        }
    }
    for client in &mut clients {
        bound_model_accum(&mut client.models);
    }
    for key in &mut keys {
        bound_model_accum(&mut key.models);
    }
    bound_client_ip_accum(&mut client_ips);
    (clients, client_ips, keys)
}

fn build_client_ips(list: &[ClientIpAccum]) -> Vec<Value> {
    let mut rows: Vec<_> = list
        .iter()
        .filter(|item| item.usage.requests > 0 || item.usage.tokens > 0)
        .collect();
    rows.sort_by(|left, right| {
        right
            .usage
            .tokens
            .cmp(&left.usage.tokens)
            .then(right.usage.requests.cmp(&left.usage.requests))
            .then(left.ip.cmp(&right.ip))
    });
    rows.into_iter()
        .take(200)
        .map(|item| {
            let mut row = usage_json(&item.usage);
            if let Some(object) = row.as_object_mut() {
                let label = if item.ip.is_empty() {
                    "未记录 IP"
                } else {
                    item.ip.as_str()
                };
                object.insert("id".to_string(), json!(item.ip));
                object.insert("label".to_string(), json!(label));
                object.insert(
                    "filterValue".to_string(),
                    json!(if item.ip.is_empty() {
                        "__unknown__"
                    } else {
                        item.ip.as_str()
                    }),
                );
            }
            row
        })
        .collect()
}

fn build_client_api_keys(keys: &[ApiKeyAccum], client_id: &str) -> Vec<Value> {
    struct KeySlice<'a> {
        identity: &'a ApiKeyIdentity,
        usage: UsageAccum,
    }
    let mut rows: Vec<KeySlice<'_>> = keys
        .iter()
        .filter_map(|key| {
            let mut usage = UsageAccum::default();
            for c in key.clients.iter().filter(|c| c.client == client_id) {
                usage.merge(&c.usage);
            }
            if usage.requests > 0 || usage.tokens > 0 {
                Some(KeySlice { identity: &key.identity, usage })
            } else {
                None
            }
        })
        .collect();
    rows.sort_by(|left, right| {
        right
            .usage
            .tokens
            .cmp(&left.usage.tokens)
            .then(right.usage.requests.cmp(&left.usage.requests))
            .then(left.identity.filter_value().cmp(&right.identity.filter_value()))
    });
    rows.into_iter()
        .map(|item| {
            let mut row = usage_json(&item.usage);
            if let Some(object) = row.as_object_mut() {
                object.insert("id".to_string(), json!(item.identity.id));
                object.insert("label".to_string(), json!(key_label(item.identity)));
                object.insert("source".to_string(), json!(item.identity.source));
                object.insert("filterValue".to_string(), json!(item.identity.filter_value()));
            }
            row
        })
        .collect()
}

fn build_source_details(
    clients: &[ClientAccum],
    keys: &[ApiKeyAccum],
    key: Option<&str>,
    client: Option<&str>,
) -> (Option<Value>, Option<Value>) {
    let detail = key
        .and_then(|filter| keys.iter().find(|item| item.identity.filter_value() == filter))
        .map(|item| {
            json!({
                "filterValue": item.identity.filter_value(),
                "label": key_label(&item.identity),
                "requests": item.usage.requests,
                "totalTokens": item.usage.tokens,
                "costUsd": item.usage.cost_usd,
                "unpricedRequests": item.usage.unpriced_requests,
                "detailsComplete": item.clients.iter().map(|c| c.usage.requests).sum::<i64>() == item.usage.requests,
                "clients": build_clients(&item.clients),
                "models": model_rows(&item.models),
            })
        })
        .or_else(|| {
            key.map(|filter| {
                json!({
                    "filterValue": filter,
                    "requests": 0,
                    "totalTokens": 0,
                    "detailsComplete": true,
                    "clients": [],
                    "models": [],
                })
            })
        });
    let client_detail = client.map(|client_id| {
        let matched = clients.iter().find(|item| item.client == client_id);
        let label = matched
            .map(|item| {
                crate::server::core::client::display_name(
                    &item.client,
                    if item.label.is_empty() {
                        client_label(&item.client)
                    } else {
                        &item.label
                    },
                )
            })
            .unwrap_or_else(|| {
                crate::server::core::client::display_name(client_id, client_label(client_id))
            });
        let total_reqs = matched.map(|item| item.usage.requests).unwrap_or(0);
        let api_keys = build_client_api_keys(keys, client_id);
        let api_keys_reqs: i64 = api_keys
            .iter()
            .filter_map(|row| row["requests"].as_i64())
            .sum();
        let models_slice = matched.map(|item| item.models.as_slice()).unwrap_or(&[]);
        let models_reqs: i64 = models_slice.iter().map(|row| row.requests).sum();
        json!({
            "id": client_id,
            "label": label,
            "requests": total_reqs,
            "totalTokens": matched.map(|item| item.usage.tokens).unwrap_or(0),
            "costUsd": matched.map(|item| item.usage.cost_usd).unwrap_or(0.0),
            "unpricedRequests": matched.map(|item| item.usage.unpriced_requests).unwrap_or(0),
            "apiKeysComplete": api_keys_reqs >= total_reqs,
            "modelsComplete": models_reqs >= total_reqs,
            "apiKeys": api_keys,
            "models": model_rows(models_slice),
        })
    });
    (detail, client_detail)
}

pub(super) fn source_summary(
    daily: &BTreeMap<String, DailyEntry>,
    start: &str,
    end: &str,
    key: Option<&str>,
    client: Option<&str>,
) -> Value {
    let (clients, client_ips, keys) = source_totals(daily, start, end);
    let built_clients = build_clients(&clients);
    // 默认首屏「调用来源透视」会选中排行第一的客户端；未指定筛选时直接内嵌该客户端的
    // 约 0.6 KB 明细，免去前端收到主报表后再串行补发一次 `view=sourceDetail` 往返。
    let default_client = if key.is_none() && client.is_none() {
        built_clients.first().and_then(|row| row.get("id").and_then(Value::as_str))
    } else {
        client
    };
    let (detail, client_detail) = build_source_details(&clients, &keys, key, default_client);
    json!({
        "clients": built_clients,
        "clientIps": build_client_ips(&client_ips),
        "apiKeys": build_keys(&keys),
        "apiKeyDetail": detail,
        "clientDetail": client_detail,
    })
}

/// 轻量来源明细视图（`view=sourceDetail`）：仅聚合目标客户端 / API Key 的分布明细，
/// 避免每次点选来源或切换时间区间都重算并重传整份报表。
pub(super) fn source_detail_only(
    daily: &BTreeMap<String, DailyEntry>,
    start: &str,
    end: &str,
    key: Option<&str>,
    client: Option<&str>,
) -> Value {
    let mut clients = Vec::new();
    let mut keys = Vec::new();
    for (_, day) in daily.range(start.to_string()..=end.to_string()) {
        let (day_clients, day_keys) = day_sources(day);
        if let Some(target_client) = client {
            for item in day_clients {
                if item.client == target_client {
                    merge_client_with_models(
                        &mut clients,
                        &item.client,
                        &item.label,
                        &item.usage,
                        &item.models,
                    );
                }
            }
        }
        for item in day_keys {
            if let Some(target_key) = key {
                if item.identity.filter_value() == target_key {
                    merge_key(&mut keys, &item);
                }
            } else if client.is_some() {
                merge_key(&mut keys, &item);
            }
        }
    }
    for item in &mut clients {
        bound_model_accum(&mut item.models);
    }
    for item in &mut keys {
        bound_model_accum(&mut item.models);
    }
    let (detail, client_detail) = build_source_details(&clients, &keys, key, client);
    json!({
        "apiKeyDetail": detail,
        "clientDetail": client_detail,
    })
}

fn model_rows(models: &[ModelAccum]) -> Vec<Value> {
    let mut rows: Vec<_> = models.iter().filter(|item| item.requests > 0 || item.tokens > 0).collect();
    rows.sort_by(|left, right| right.tokens.cmp(&left.tokens).then(right.requests.cmp(&left.requests)).then(left.model.cmp(&right.model)));
    rows.into_iter().map(|item| json!({
        "model": item.model, "label": if item.model.is_empty() { "未知模型" } else { &item.model },
        "requests": item.requests, "totalTokens": item.tokens,
        "costUsd": item.cost_usd, "unpricedRequests": item.unpriced_requests,
    })).collect()
}

pub(super) fn source_breakdown(day: &DailyEntry) -> (Vec<Value>, Vec<Value>) {
    let (clients, keys) = day_sources(day);
    let clients = build_clients(&clients).into_iter().map(|mut row| {
        row["tokens"] = row["totalTokens"].clone();
        row
    }).collect();
    let keys = build_keys(&keys).into_iter().map(|mut row| {
        row["id"] = row["filterValue"].clone();
        row["tokens"] = row["totalTokens"].clone();
        row
    }).collect();
    (clients, keys)
}

pub(super) fn day_usage(day: &DailyEntry) -> UsageAccum {
    let (clients, _) = day_sources(day);
    let mut usage = UsageAccum::default();
    for client in clients { usage.merge(&client.usage); }
    usage.requests = day.requests;
    usage.successful = day.successful;
    usage.tokens = day.tokens;
    usage.cost_usd = day.cost_usd;
    usage.unpriced_requests = day.unpriced_requests;
    usage
}

pub(super) fn all_model_rows(models: &[ModelAccum]) -> Vec<Value> {
    let mut rows = model_breakdown_json(models);
    for item in models.iter().filter(|item| item.requests > 0 && item.tokens == 0) {
        rows.push(json!({
            "model": item.model,
            "label": if item.model.is_empty() { "未知模型" } else { &item.model },
            "tokens": 0,
            "requests": item.requests,
            "costUsd": item.cost_usd,
            "unpricedRequests": item.unpriced_requests,
        }));
    }
    rows
}
