//! Span export over OTLP/HTTP (`observability-traces` spec, ADR-012). Each test
//! installs the production subscriber and exporter, aimed at a stub collector,
//! and drives the real router or the production middleware.

mod common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::{Router, body::Body, http::Request, http::StatusCode, routing::get};
use serde_json::json;
use tracing::subscriber::DefaultGuard;

use eventManagement_api::api;
use eventManagement_api::config::{AppConfig, HttpConfig, RetryConfig, TraceExportConfig};
use eventManagement_api::telemetry::{self, Telemetry};

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{insert, published};
use common::logs::LogCapture;
use common::otlp_stub::{
    OtlpStub, SPAN_KIND_SERVER, STATUS_CODE_ERROR, Scripted, export_to, fast_retry,
};
use common::{create_request, send};

/// Traefik's example trace: trace id, then the caller's span id.
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_SPAN_ID: &str = "00f067aa0ba902b7";
const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

/// Longest wait for a span to reach the stub; the export interval is 100 ms.
const DELIVERY: Duration = Duration::from_secs(5);

/// The production subscriber and exporter, installed for this thread.
struct Exporting {
    logs: LogCapture,
    telemetry: Option<Telemetry>,
    _guard: DefaultGuard,
}

impl Exporting {
    /// Shuts down as `main.rs` does: on a blocking thread, returning its result.
    async fn shutdown(&mut self) -> Result<(), String> {
        let telemetry = self.telemetry.take().expect("already shut down");
        tokio::task::spawn_blocking(move || telemetry.shutdown())
            .await
            .unwrap()
    }
}

fn exporting(export: &TraceExportConfig, retry: &RetryConfig) -> Exporting {
    let logs = LogCapture::default();
    let log = eventManagement_api::config::LogConfig {
        format: eventManagement_api::config::LogFormat::Json,
        level: "info".to_string(),
    };
    let (subscriber, telemetry) = telemetry::build(&log, export, retry, logs.clone());
    Exporting {
        logs,
        telemetry: Some(telemetry),
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

/// The production middleware around `/ping` (200) and `/slow` (cut at 150 ms).
fn ping_router() -> Router {
    api::layers(
        Router::new()
            .route("/ping", get(|| async { axum::Json(json!({"pong": true})) }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    "too late"
                }),
            ),
        &HttpConfig {
            request_timeout: Duration::from_millis(150),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

fn request(method: &str, uri: &str, traceparent: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(value) = traceparent {
        builder = builder.header("traceparent", value);
    }
    builder.body(Body::empty()).unwrap()
}

/// The export settings Event Service reads from these variables.
fn export_config(vars: &[(&str, &str)]) -> TraceExportConfig {
    let mut map: HashMap<&str, &str> = HashMap::from([
        ("DATABASE_URL", "postgres://u:p@localhost/db"),
        ("JWT_SECRET", "trace-export-test-secret"),
        ("OTEL_TRACES_EXPORT_INTERVAL_MS", "100"),
    ]);
    map.extend(vars.iter().copied());
    AppConfig::from_lookup(|name| map.get(name).map(|v| v.to_string()))
        .unwrap()
        .trace_export
}

// --- Spans are exported when an endpoint is set ----------------------------------------

#[tokio::test]
async fn one_request_reaches_the_collector_as_otlp_protobuf() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 30)).await;
    let stub = OtlpStub::start();
    let _exporting = exporting(&export_to(&stub.url), &fast_retry());

    let uri = format!("/api/v1/events/{}", event.id);
    let (status, _) = send(
        &common::app(&db.conn),
        request("GET", &uri, Some(TRACEPARENT)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let span = stub.span_of_trace(TRACE_ID, DELIVERY).await;
    assert_eq!(span.service_name.as_deref(), Some("event-management"));
    let requests = stub.requests();
    assert!(!requests.is_empty());
    for received in requests {
        assert_eq!(received.method, "POST");
        assert_eq!(received.path, "/v1/traces");
        assert_eq!(
            received.content_type.as_deref(),
            Some("application/x-protobuf")
        );
    }
}

#[tokio::test]
async fn endpoint_with_a_trailing_slash_gets_no_double_slash() {
    let stub = OtlpStub::start();
    let export = export_config(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &format!("{}/", stub.url)),
        ("OTEL_SERVICE_NAME", "events-under-test"),
    ]);
    let _exporting = exporting(&export, &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;

    let span = stub.span_of_trace(TRACE_ID, DELIVERY).await;
    assert_eq!(span.service_name.as_deref(), Some("events-under-test"));
    assert!(
        stub.requests().iter().all(|r| r.path == "/v1/traces"),
        "{:?}",
        stub.requests()
    );
}

// --- No export without an endpoint ----------------------------------------------------

#[tokio::test]
async fn nothing_is_exported_without_an_endpoint() {
    let stub = OtlpStub::start();
    let mut export = export_to(&stub.url);
    export.endpoint = None;
    let mut exporting = exporting(&export, &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;
    exporting.shutdown().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(stub.requests().is_empty(), "{:?}", stub.requests());
    let completed = exporting.logs.one("request completed");
    assert_eq!(completed["trace_id"], TRACE_ID);
}

// --- The server span describes the request ---------------------------------------------

#[tokio::test]
async fn server_span_of_an_event_read() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 30)).await;
    let stub = OtlpStub::start();
    let _exporting = exporting(&export_to(&stub.url), &fast_retry());

    let uri = format!("/api/v1/events/{}", event.id);
    let (status, _) = send(
        &common::app(&db.conn),
        request("GET", &uri, Some(TRACEPARENT)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let span = stub.span_of_trace(TRACE_ID, DELIVERY).await;
    assert_eq!(span.span.kind, SPAN_KIND_SERVER);
    assert_eq!(span.name(), "GET /api/v1/events/:id");
    assert_eq!(span.parent_span_id(), PARENT_SPAN_ID);
    assert_eq!(span.string("http.request.method"), Some("GET"));
    assert_eq!(span.string("http.route"), Some("/api/v1/events/:id"));
    assert_eq!(span.int("http.response.status_code"), Some(200));
    assert_ne!(span.status_code(), STATUS_CODE_ERROR);
}

#[tokio::test]
async fn server_error_marks_the_span_as_an_error() {
    let stub = OtlpStub::start();
    let _exporting = exporting(&export_to(&stub.url), &fast_retry());

    let (status, _) = send(&ping_router(), request("GET", "/slow", Some(TRACEPARENT))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let span = stub.span_of_trace(TRACE_ID, DELIVERY).await;
    assert_eq!(span.name(), "GET /slow");
    assert_eq!(span.int("http.response.status_code"), Some(503));
    assert_eq!(span.status_code(), STATUS_CODE_ERROR);
}

#[tokio::test]
async fn health_check_is_not_exported() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let stub = OtlpStub::start();
    let _exporting = exporting(&export_to(&stub.url), &fast_retry());

    let health_trace = "11111111111111111111111111111111";
    let (status, _) = send(
        &app,
        request(
            "GET",
            "/health",
            Some(&format!("00-{health_trace}-00f067aa0ba902b7-01")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A later request is exported, so the health check had its chance too.
    send(&app, request("GET", "/api/v1/events", Some(TRACEPARENT))).await;

    let spans = stub
        .wait_for(DELIVERY, |spans| {
            spans.iter().any(|span| span.trace_id() == TRACE_ID)
        })
        .await;
    assert!(
        spans
            .iter()
            .all(|span| span.trace_id() != health_trace && !span.name().contains("/health")),
        "{:?}",
        spans.iter().map(|s| s.name()).collect::<Vec<_>>()
    );
}

// --- Sampling ------------------------------------------------------------------------

#[tokio::test]
async fn request_without_traceparent_starts_an_exported_trace() {
    let stub = OtlpStub::start();
    let exporting = exporting(&export_to(&stub.url), &fast_retry());

    send(&ping_router(), request("GET", "/ping", None)).await;

    let trace_id = exporting.logs.one("request completed")["trace_id"]
        .as_str()
        .unwrap()
        .to_string();
    let span = stub.span_of_trace(&trace_id, DELIVERY).await;
    assert_eq!(span.name(), "GET /ping");
    assert_eq!(span.parent_span_id(), "");
}

#[tokio::test]
async fn unsampled_caller_is_not_exported_but_keeps_its_trace_id() {
    let stub = OtlpStub::start();
    let exporting = exporting(&export_to(&stub.url), &fast_retry());
    let unsampled = "22222222222222222222222222222222";

    send(
        &ping_router(),
        request(
            "GET",
            "/ping",
            Some(&format!("00-{unsampled}-00f067aa0ba902b7-00")),
        ),
    )
    .await;
    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;

    let spans = stub
        .wait_for(DELIVERY, |spans| {
            spans.iter().any(|span| span.trace_id() == TRACE_ID)
        })
        .await;
    assert!(spans.iter().all(|span| span.trace_id() != unsampled));
    let lines = exporting.logs.with_message("request completed");
    assert_eq!(lines[0]["trace_id"], unsampled);
}

// --- Export never affects a request ---------------------------------------------------

#[tokio::test]
async fn unreachable_collector_does_not_stop_an_event_creation() {
    let db = TestDb::new().await;
    let mut export = export_to("http://127.0.0.1:9");
    export.timeout = Duration::from_millis(200);
    let _exporting = exporting(&export, &fast_retry());

    let bearer = organizer_bearer(ORGANIZER_ID);
    let (status, _) = send(
        &common::app(&db.conn),
        create_request(&bearer, &json!({"name": "Exported or not"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn slow_collector_does_not_slow_requests() {
    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(200).with_delay(Duration::from_secs(1)); 10]);
    let mut export = export_to(&stub.url);
    export.timeout = Duration::from_millis(200);
    export.interval = Duration::from_millis(20);
    let _exporting = exporting(&export, &fast_retry());
    let router = ping_router();

    for _ in 0..10 {
        let started = Instant::now();
        let (status, _) = send(&router, request("GET", "/ping", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "{:?}",
            started.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        !stub.requests().is_empty(),
        "the collector was never called"
    );
}

#[tokio::test]
async fn full_queue_drops_spans_and_answers_every_request() {
    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(200).with_delay(Duration::from_secs(30)); 20]);
    let mut export = export_to(&stub.url);
    export.timeout = Duration::from_millis(200);
    export.interval = Duration::from_millis(10);
    export.max_queue_size = 2;
    export.batch_size = 1;
    let _exporting = exporting(&export, &fast_retry());
    let router = ping_router();

    for _ in 0..20 {
        let (status, body) = send(&router, request("GET", "/ping", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"pong": true}));
    }
}

// --- Retries --------------------------------------------------------------------------

#[tokio::test]
async fn export_is_retried_after_a_failure() {
    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(503)]);
    let _exporting = exporting(&export_to(&stub.url), &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;

    stub.span_of_trace(TRACE_ID, DELIVERY).await;
    let statuses: Vec<u16> = stub.requests().iter().map(|r| r.status).collect();
    assert_eq!(statuses[..2], [503, 200], "{statuses:?}");
}

#[tokio::test]
async fn export_gives_up_after_the_configured_attempts() {
    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(503); 5]);
    let retry = RetryConfig {
        max_attempts: 2,
        ..fast_retry()
    };
    let mut exporting = exporting(&export_to(&stub.url), &retry);

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;
    // The shutdown flush sends the span if the timer has not, and ends all export.
    let _ = exporting.shutdown().await;

    assert!(stub.spans().is_empty());
    assert_eq!(stub.requests().len(), 2, "{:?}", stub.requests());
}

// --- Spans are flushed before exit (graceful-shutdown) -----------------------------------

#[tokio::test]
async fn shutdown_sends_the_span_of_the_last_request() {
    let stub = OtlpStub::start();
    let mut export = export_to(&stub.url);
    export.interval = Duration::from_secs(60);
    let mut exporting = exporting(&export, &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;
    assert!(stub.spans().is_empty(), "exported before the shutdown");
    exporting.shutdown().await.unwrap();

    assert!(
        stub.spans().iter().any(|span| span.trace_id() == TRACE_ID),
        "{:?}",
        stub.requests()
    );
}

#[tokio::test]
async fn shutdown_waits_at_most_the_timeout_for_a_collector_that_does_not_answer() {
    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(200).with_delay(Duration::from_secs(30)); 5]);
    let mut export = export_to(&stub.url);
    export.interval = Duration::from_secs(60);
    export.timeout = Duration::from_millis(300);
    let mut exporting = exporting(&export, &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;
    let started = Instant::now();
    let _ = exporting.shutdown().await;

    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert!(!stub.requests().is_empty(), "no export was attempted");
}

#[tokio::test]
async fn shutdown_returns_quickly_when_nothing_listens() {
    let mut export = export_to("http://127.0.0.1:9");
    export.interval = Duration::from_secs(60);
    export.timeout = Duration::from_millis(300);
    let mut exporting = exporting(&export, &fast_retry());

    send(&ping_router(), request("GET", "/ping", Some(TRACEPARENT))).await;
    let started = Instant::now();
    let _ = exporting.shutdown().await;

    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}
