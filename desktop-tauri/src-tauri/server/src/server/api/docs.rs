use axum::extract::{Query, State};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::http::ok_json;
use crate::server::ServerState;

#[derive(Deserialize, Default)]
pub struct DocsQuery {
    pub locale: Option<String>,
    #[serde(default)]
    pub rev: Option<String>,
}

fn docs_revision_token(snapshot: &Value) -> String {
    let meta = &snapshot["meta"];
    format!(
        "{}:{}:{}:{}:{}",
        meta["source"].as_str().unwrap_or(""),
        meta["resolvedLocale"].as_str().unwrap_or(""),
        meta["revision"].as_str().unwrap_or(""),
        meta["updatedAt"].as_str().unwrap_or(""),
        if meta["fallback"].as_bool().unwrap_or(false) { "1" } else { "0" },
    )
}

pub async fn get(State(state): State<ServerState>, Query(query): Query<DocsQuery>) -> Response {
    let mut snapshot = state.docs().snapshot(query.locale.as_deref());
    let revision = docs_revision_token(&snapshot);
    let payload = if query.rev.as_deref() == Some(revision.as_str()) {
        json!({
            "unchanged": true,
            "revision": revision,
            "meta": snapshot["meta"].clone(),
        })
    } else {
        snapshot["revision"] = json!(revision);
        snapshot
    };
    let mut response = ok_json(payload);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub async fn refresh(
    State(state): State<ServerState>,
    body: Option<Json<DocsQuery>>,
) -> Response {
    let locale = body.and_then(|Json(q)| q.locale);
    let mut snapshot = state.docs().refresh_now(locale.as_deref()).await;
    let revision = docs_revision_token(&snapshot);
    snapshot["revision"] = json!(revision);
    let mut response = ok_json(snapshot);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
