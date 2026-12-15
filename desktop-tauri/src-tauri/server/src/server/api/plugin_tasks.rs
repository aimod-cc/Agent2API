use axum::{body::Bytes, extract::State, response::Response};
use serde_json::{json, Value};
use crate::server::{errors::management_error, http::{ok_json, parse_body}, ServerState};
use crate::server::core::plugin_host::wasm::tasks;

pub async fn list(State(state): State<ServerState>) -> Response {
    ok_json(json!({ "tasks": tasks::snapshot(state.store()) }))
}

pub async fn configure(State(state): State<ServerState>, body: Bytes) -> Response {
    let value = parse_body(&body).unwrap_or(Value::Null);
    let provider = value["provider"].as_str().unwrap_or("");
    let id = value["task"].as_str().unwrap_or("");
    match tasks::configure(provider, id, &value["settings"]) {
        Ok(()) => list(State(state)).await,
        Err(error) => management_error(400, error),
    }
}

pub async fn run(State(state): State<ServerState>, body: Bytes) -> Response {
    let value = parse_body(&body).unwrap_or(Value::Null);
    let provider = value["provider"].as_str().unwrap_or("");
    let id = value["task"].as_str().unwrap_or("");
    let account = value.get("account").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let accepted = value.get("background").and_then(Value::as_bool).unwrap_or(false);
    let result = match (account, accepted) {
        (Some(account_id), true) => tasks::launch_account(state.store().clone(), provider, id, account_id).await,
        (Some(account_id), false) => tasks::retry_account(state.store(), provider, id, account_id).await,
        (None, true) => tasks::launch(state.store().clone(), provider, id).await,
        (None, false) => tasks::run(state.store(), provider, id, true).await,
    };
    match result {
        Ok(value) => ok_json(value),
        Err(error) => management_error(400, error),
    }
}
