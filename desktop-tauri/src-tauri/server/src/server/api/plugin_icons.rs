use axum::body::Body;
use axum::extract::Path;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

fn build_icon_response(
    file: &str,
    headers: &HeaderMap,
    image: Option<(Body, &'static str)>,
) -> Response {
    let Some((body, mime)) = image else {
        let mut response = StatusCode::NOT_FOUND.into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    };
    let etag = format!("\"{file}\"");
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|entry| entry.trim().trim_start_matches("W/") == etag)
        });
    let mut response = if matches {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        body.into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    if let Ok(etag) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, etag);
    }
    response
}

pub async fn serve(Path(file): Path<String>, headers: HeaderMap) -> Response {
    let name = file.clone();
    let image = tokio::task::spawn_blocking(move || {
        crate::server::core::plugin_host::script::icons::read(&name)
            .map(|(bytes, mime)| (Body::from(bytes), mime))
    })
    .await
    .ok()
    .flatten();
    build_icon_response(&file, &headers, image)
}

pub async fn serve_pack_icon(Path(file): Path<String>, headers: HeaderMap) -> Response {
    let name = file.clone();
    let image = tokio::task::spawn_blocking(move || {
        crate::server::core::plugin_host::icon_store::read(&name)
            .map(|(bytes, mime)| (Body::from(bytes.to_vec()), mime))
    })
    .await
    .ok()
    .flatten();
    build_icon_response(&file, &headers, image)
}
