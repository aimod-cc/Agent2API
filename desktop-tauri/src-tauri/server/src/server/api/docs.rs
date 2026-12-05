use axum::extract::{Query, State};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;

use crate::server::http::ok_json;
use crate::server::ServerState;

#[derive(Deserialize, Default)]
pub struct DocsQuery {
    pub locale: Option<String>,
}

pub async fn get(State(state): State<ServerState>, Query(query): Query<DocsQuery>) -> Response {
    let mut response = ok_json(state.docs().snapshot(query.locale.as_deref()));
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
    let mut response = ok_json(state.docs().refresh_now(locale.as_deref()).await);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
