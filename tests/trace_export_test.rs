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
use eventManagement_api::config::{IdempotencyConfig, PublishJobConfig};
use eventManagement_api::model::{event, outbox};
use eventManagement_api::repository::PropagationRepository;
use eventManagement_api::service::publish_job;
use eventManagement_api::telemetry::{self, Telemetry};

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::draft;
use common::fixtures::{days, insert, now, published, scheduled};
use common::kafka::{publisher, topic, unreachable_publisher};
use common::logs::{LogCapture, keep_interest_shared};
use common::otlp_stub::{
    OtlpStub, ReceivedSpan, SPAN_KIND_CLIENT, SPAN_KIND_PRODUCER, SPAN_KIND_SERVER,
    STATUS_CODE_ERROR, Scripted, export_to, fast_retry,
};
use common::trace::stored_parent;
use common::venue_stub::VenueStub;
use common::{create_request, json_request, send};
use uuid::Uuid;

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
    keep_interest_shared();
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

// --- Each Venue Service attempt runs in a client span ---------------------------------------

/// Saves a fixture venue on a new draft through the real router, with Venue
/// Service at `venue_url`, and returns the status and the organizer's token.
async fn save_venue(db: &TestDb, venue_url: &str, venue_id: Uuid) -> (StatusCode, String) {
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let token = organizer_bearer(ORGANIZER_ID);
    let mut request = json_request(
        "PUT",
        &format!("/api/v1/events/{}/venue", event.id),
        Some(&token),
        None,
        &json!({"venue_id": venue_id, "zones": []}),
    );
    request
        .headers_mut()
        .insert("traceparent", TRACEPARENT.parse().unwrap());
    let (status, _) = send(&common::app_with_venue(&db.conn, venue_url), request).await;
    (status, token)
}

/// Waits for the save's server span and `count` client spans, and returns the
/// server span and the client spans in the order they started.
async fn venue_spans(stub: &OtlpStub, count: usize) -> (ReceivedSpan, Vec<ReceivedSpan>) {
    let spans = stub
        .wait_for(DELIVERY, |spans| {
            spans.iter().any(|s| s.span.kind == SPAN_KIND_SERVER)
                && spans
                    .iter()
                    .filter(|s| s.span.kind == SPAN_KIND_CLIENT)
                    .count()
                    >= count
        })
        .await;
    let server = spans
        .iter()
        .find(|s| s.span.kind == SPAN_KIND_SERVER)
        .unwrap()
        .clone();
    let mut clients: Vec<ReceivedSpan> = spans
        .into_iter()
        .filter(|s| s.span.kind == SPAN_KIND_CLIENT)
        .collect();
    clients.sort_by_key(|s| s.span.start_time_unix_nano);
    (server, clients)
}

/// What every client span has, whatever the answer.
fn assert_client_span(span: &ReceivedSpan, server: &ReceivedSpan, template: &str, token: &str) {
    assert_eq!(span.name(), format!("GET {template}"));
    assert_eq!(span.trace_id(), TRACE_ID);
    assert_eq!(span.parent_span_id(), server.span_id());
    assert_eq!(span.string("http.request.method"), Some("GET"));
    assert_eq!(span.string("url.template"), Some(template));
    assert_eq!(span.string("server.address"), Some("127.0.0.1"));
    assert!(span.int("server.port").is_some_and(|port| port > 0));
    assert_eq!(span.string("peer.service"), Some("venue-service"));
    let bare_token = token.trim_start_matches("Bearer ");
    for text in span.attribute_texts() {
        assert!(!text.contains(bare_token), "token in {text}");
        assert!(!text.contains("version="), "query in {text}");
    }
}

#[tokio::test]
async fn venue_save_exports_a_client_span_per_request() {
    let db = TestDb::new().await;
    let venue = VenueStub::start().await;
    let venue_id = Uuid::new_v4();
    venue.add_fixture_venue(venue_id);
    let collector = OtlpStub::start();
    let _exporting = exporting(&export_to(&collector.url), &fast_retry());

    let (status, token) = save_venue(&db, &venue.url, venue_id).await;
    assert_eq!(status, StatusCode::OK);

    let (server, clients) = venue_spans(&collector, 2).await;
    assert_eq!(server.name(), "PUT /api/v1/events/:id/venue");
    assert_eq!(clients.len(), 2);
    for (span, template) in clients.iter().zip(["/venues/{id}", "/venues/{id}/map"]) {
        assert_client_span(span, &server, template, &token);
        assert_eq!(span.int("http.response.status_code"), Some(200));
        assert_eq!(span.int("http.request.resend_count"), None);
        assert_ne!(span.status_code(), STATUS_CODE_ERROR);
    }
}

#[tokio::test]
async fn retried_venue_attempt_has_its_own_span() {
    let db = TestDb::new().await;
    let venue = VenueStub::start().await;
    venue.script(&[Scripted::status(503)]);
    let venue_id = Uuid::new_v4();
    venue.add_fixture_venue(venue_id);
    let collector = OtlpStub::start();
    let _exporting = exporting(&export_to(&collector.url), &fast_retry());

    let (status, token) = save_venue(&db, &venue.url, venue_id).await;
    assert_eq!(status, StatusCode::OK);

    let (server, clients) = venue_spans(&collector, 3).await;
    let (first, retry) = (&clients[0], &clients[1]);
    assert_client_span(first, &server, "/venues/{id}", &token);
    assert_client_span(retry, &server, "/venues/{id}", &token);
    assert_eq!(first.int("http.response.status_code"), Some(503));
    assert_eq!(first.status_code(), STATUS_CODE_ERROR);
    assert_eq!(first.int("http.request.resend_count"), None);
    assert_eq!(retry.int("http.response.status_code"), Some(200));
    assert_eq!(retry.int("http.request.resend_count"), Some(1));
    assert_ne!(retry.status_code(), STATUS_CODE_ERROR);
}

#[tokio::test]
async fn venue_attempt_without_an_answer_has_an_error_type() {
    let db = TestDb::new().await;
    let collector = OtlpStub::start();
    let _exporting = exporting(&export_to(&collector.url), &fast_retry());

    let (status, token) = save_venue(&db, common::NO_VENUE_SERVICE, Uuid::new_v4()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let (server, clients) = venue_spans(&collector, 3).await;
    assert_eq!(clients.len(), 3, "one span per attempt");
    for span in &clients {
        assert_client_span(span, &server, "/venues/{id}", &token);
        assert_eq!(span.string("error.type"), Some("connection"));
        assert_eq!(span.int("http.response.status_code"), None);
        assert_eq!(span.status_code(), STATUS_CODE_ERROR);
    }
}

#[tokio::test]
async fn final_answer_from_venue_service_is_not_an_error() {
    let db = TestDb::new().await;
    let venue = VenueStub::start().await;
    let collector = OtlpStub::start();
    let _exporting = exporting(&export_to(&collector.url), &fast_retry());

    // An unknown venue: Venue Service answers 404.
    let (status, token) = save_venue(&db, &venue.url, Uuid::new_v4()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (server, clients) = venue_spans(&collector, 1).await;
    assert_eq!(clients.len(), 1);
    assert_client_span(&clients[0], &server, "/venues/{id}", &token);
    assert_eq!(clients[0].int("http.response.status_code"), Some(404));
    assert_ne!(clients[0].status_code(), STATUS_CODE_ERROR);
}

// --- Background runs and the Kafka producer span -------------------------------------------

const LEAD_DAYS: u32 = 10;

/// A `Scheduled` event whose visibility moment has passed, not yet published.
async fn due_event(db: &TestDb) -> Uuid {
    let now = now();
    insert(
        &db.conn,
        event::Model {
            event_starts_at: Some(now + days(29)),
            sale_starts_at: Some(now + days(9)),
            sale_ends_at: Some(now + days(28)),
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await
    .id
}

/// `n` due events published by `drain`, outside any span: rows without context.
async fn untraced_rows(db: &TestDb, n: usize) {
    for _ in 0..n {
        due_event(db).await;
    }
    let repo = PropagationRepository::new(db.conn.clone());
    assert_eq!(
        publish_job::drain(&repo, LEAD_DAYS, 100).await.unwrap() as usize,
        n
    );
}

async fn outbox_rows(db: &TestDb) -> Vec<outbox::Model> {
    use sea_orm::{EntityTrait, QueryOrder};
    outbox::Entity::find()
        .order_by_asc(outbox::Column::Id)
        .all(&db.conn)
        .await
        .unwrap()
}

fn named<'a>(spans: &'a [ReceivedSpan], name: &str) -> Vec<&'a ReceivedSpan> {
    spans.iter().filter(|span| span.name() == name).collect()
}

fn producers(spans: &[ReceivedSpan]) -> Vec<&ReceivedSpan> {
    spans
        .iter()
        .filter(|span| span.span.kind == SPAN_KIND_PRODUCER)
        .collect()
}

#[tokio::test]
async fn publish_job_run_is_a_root_span_whose_trace_its_rows_carry() {
    let db = TestDb::new().await;
    let id = due_event(&db).await;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    let job = PublishJobConfig {
        visibility_lead_days: LEAD_DAYS,
        interval: Duration::from_secs(60),
        batch_size: 100,
    };
    let idempotency = IdempotencyConfig {
        key_ttl: Duration::from_secs(24 * 3600),
    };
    let repo = PropagationRepository::new(db.conn.clone());
    assert_eq!(
        publish_job::run_once(&repo, &job, &idempotency)
            .await
            .unwrap(),
        1
    );
    exporting.shutdown().await.unwrap();

    let spans = collector.spans();
    let runs = named(&spans, "publish job");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].parent_span_id(), "");
    assert_eq!(runs[0].int("published"), Some(1));
    let row = outbox_rows(&db).await.pop().unwrap();
    assert_eq!(row.event_id, id);
    let stored = stored_parent(&row);
    assert_eq!(runs[0].trace_id(), stored.trace_id);
    assert_eq!(runs[0].span_id(), stored.span_id);
}

#[tokio::test]
async fn idle_relay_run_exports_no_span() {
    let db = TestDb::new().await;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic()))
        .await
        .unwrap();
    assert_eq!(run.read, 0);
    exporting.shutdown().await.unwrap();

    assert!(collector.spans().is_empty(), "{:?}", collector.spans());
}

#[tokio::test]
async fn relay_run_with_rows_exports_one_run_span() {
    let db = TestDb::new().await;
    untraced_rows(&db, 2).await;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic()))
        .await
        .unwrap();
    assert_eq!(run.sent, 2);
    exporting.shutdown().await.unwrap();

    let spans = collector.spans();
    let runs = named(&spans, "outbox relay");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].parent_span_id(), "");
    assert_eq!(runs[0].int("read"), Some(2));
    assert_eq!(runs[0].int("sent"), Some(2));
    assert_ne!(runs[0].status_code(), STATUS_CODE_ERROR);
}

#[tokio::test]
async fn producer_span_continues_the_edits_trace_and_links_the_run() {
    let db = TestDb::new().await;
    untraced_rows(&db, 1).await;
    let id = outbox_rows(&db).await[0].event_id;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    let mut edit = json_request(
        "PATCH",
        &format!("/api/v1/events/{id}"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        &json!({"description": "Traced edit"}),
    );
    edit.headers_mut()
        .insert("traceparent", TRACEPARENT.parse().unwrap());
    assert_eq!(send(&common::app(&db.conn), edit).await.0, StatusCode::OK);
    let topic = topic();
    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic))
        .await
        .unwrap();
    assert_eq!(run.sent, 2);
    exporting.shutdown().await.unwrap();

    let spans = collector.spans();
    let server = named(&spans, "PATCH /api/v1/events/:id")[0];
    let relay = named(&spans, "outbox relay")[0];
    let producer = *producers(&spans)
        .iter()
        .find(|span| span.trace_id() == TRACE_ID)
        .expect("a producer span in the edit's trace");
    let edit_row = outbox_rows(&db).await.pop().unwrap();
    assert_eq!(producer.name(), format!("send {topic}"));
    assert_eq!(producer.parent_span_id(), server.span_id());
    assert_eq!(producer.linked_span_ids(), vec![relay.span_id()]);
    assert_eq!(producer.string("messaging.system"), Some("kafka"));
    assert_eq!(producer.string("messaging.operation.type"), Some("send"));
    assert_eq!(
        producer.string("messaging.destination.name"),
        Some(topic.as_str())
    );
    assert_eq!(
        producer.string("messaging.kafka.message.key"),
        Some(id.to_string().as_str())
    );
    assert_eq!(producer.int("outbox.id"), Some(edit_row.id));
    assert!(
        producer
            .string("messaging.destination.partition.id")
            .is_some()
    );
    assert!(producer.int("messaging.kafka.offset").is_some());
    assert_ne!(producer.status_code(), STATUS_CODE_ERROR);
}

#[tokio::test]
async fn producer_span_records_an_unreachable_broker() {
    let db = TestDb::new().await;
    untraced_rows(&db, 1).await;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &unreachable_publisher(&topic()))
        .await
        .unwrap();
    assert!(run.failed);
    exporting.shutdown().await.unwrap();

    let spans = collector.spans();
    let producer = producers(&spans)[0];
    assert_eq!(producer.string("error.type"), Some("MessageTimedOut"));
    assert_eq!(producer.status_code(), STATUS_CODE_ERROR);
    assert_eq!(producer.int("messaging.kafka.offset"), None);
    assert_eq!(
        named(&spans, "outbox relay")[0].status_code(),
        STATUS_CODE_ERROR
    );
}

#[tokio::test]
async fn row_without_context_is_sent_in_a_child_of_the_run() {
    let db = TestDb::new().await;
    untraced_rows(&db, 1).await;
    let collector = OtlpStub::start();
    let mut exporting = exporting(&export_to(&collector.url), &fast_retry());

    PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic()))
        .await
        .unwrap();
    exporting.shutdown().await.unwrap();

    let spans = collector.spans();
    let relay = named(&spans, "outbox relay")[0];
    let producer = producers(&spans)[0];
    assert_eq!(producer.parent_span_id(), relay.span_id());
    assert_eq!(producer.trace_id(), relay.trace_id());
    assert!(producer.linked_span_ids().is_empty());
}
