//! W3C trace context helpers: parse `traceparent`, read an outbox row's stored
//! context, and add trace headers to a request (ADR-012).

use std::collections::HashMap;

use axum::body::Body;
use axum::http::Request;

use eventManagement_api::model::outbox;

/// The trace id the request tests send.
pub const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
/// The caller's span id in `TRACEPARENT`.
pub const PARENT_SPAN_ID: &str = "00f067aa0ba902b7";
/// A sampled `traceparent` with `TRACE_ID`.
pub const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

/// The parts of a `traceparent` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceParent {
    pub trace_id: String,
    pub span_id: String,
    pub flags: String,
}

impl TraceParent {
    /// Parses a version `00` header. Panics when it is malformed.
    pub fn parse(header: &str) -> Self {
        let parts: Vec<&str> = header.split('-').collect();
        assert_eq!(parts.len(), 4, "malformed traceparent {header:?}");
        assert_eq!(parts[0], "00", "{header:?}");
        TraceParent {
            trace_id: parts[1].to_string(),
            span_id: parts[2].to_string(),
            flags: parts[3].to_string(),
        }
    }
}

/// The headers stored in a row's `trace_context`, or `None` when it is `NULL`.
pub fn stored(row: &outbox::Model) -> Option<HashMap<String, String>> {
    row.trace_context
        .as_deref()
        .map(|text| serde_json::from_str(text).expect("trace_context is a JSON object"))
}

/// The parsed `traceparent` a row stored. Panics when it has none.
pub fn stored_parent(row: &outbox::Model) -> TraceParent {
    let headers = stored(row).unwrap_or_else(|| panic!("row {} has no trace context", row.id));
    TraceParent::parse(&headers["traceparent"])
}

/// `request` with these trace headers.
pub fn with_trace(
    mut request: Request<Body>,
    traceparent: &str,
    tracestate: Option<&str>,
) -> Request<Body> {
    let headers = request.headers_mut();
    headers.insert("traceparent", traceparent.parse().unwrap());
    if let Some(state) = tracestate {
        headers.insert("tracestate", state.parse().unwrap());
    }
    request
}
