use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::server::core::debug_traffic::TrafficCapture;
use crate::server::core::upstream::usage::RequestTelemetry;

struct TraceEntry {
    telemetry: Weak<RequestTelemetry>,
    capture: Option<Weak<TrafficCapture>>,
}

fn entries() -> &'static Mutex<HashMap<String, TraceEntry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<String, TraceEntry>>> = OnceLock::new();
    ENTRIES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register(telemetry: &Arc<RequestTelemetry>) -> Option<String> {
    let mut map = entries().lock().ok()?;
    map.retain(|_, entry| entry.telemetry.strong_count() > 0);
    if map.len() >= 4096 {
        return None;
    }
    let id = crate::server::core::protocol::random_id("script-trace");
    map.insert(
        id.clone(),
        TraceEntry {
            telemetry: Arc::downgrade(telemetry),
            capture: telemetry.capture().map(|capture| Arc::downgrade(&capture)),
        },
    );
    Some(id)
}

pub fn find(id: &str) -> Option<Arc<TrafficCapture>> {
    entries()
        .lock()
        .ok()?
        .get(id)?
        .capture
        .as_ref()?
        .upgrade()
}

pub fn note_upstream_request_id(id: &str, headers: &axum::http::HeaderMap) {
    let telemetry = entries()
        .lock()
        .ok()
        .and_then(|map| map.get(id).and_then(|entry| entry.telemetry.upgrade()));
    if let Some(telemetry) = telemetry {
        telemetry.note_upstream_request_id(headers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_upstream_request_id_without_debug_capture() {
        let telemetry = Arc::new(RequestTelemetry::new());
        assert!(telemetry.capture().is_none());
        let id = register(&telemetry).expect("应始终分配 trace id");
        assert!(find(&id).is_none());

        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HeaderName::from_static("x-request-id"),
            axum::http::HeaderValue::from_static("wasm-up-1"),
        );
        note_upstream_request_id(&id, &headers);
        assert_eq!(telemetry.snapshot().upstream_request_id, "x-request-id: wasm-up-1");
    }
}
