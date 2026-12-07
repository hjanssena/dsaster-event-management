//! What Event Service logs and the trace context of its work
//! (`observability-logs` and `observability-traces` specs, ADR-012).
//! Each test captures the lines of the production subscriber.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use axum::{Router, body::Body, http::Request, http::StatusCode, routing::get};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::api;
use eventManagement_api::config::{AppConfig, HttpConfig};
use eventManagement_api::model::event;
use eventManagement_api::repository::PropagationRepository;
use eventManagement_api::service::publish_job;

use common::auth::{ORGANIZER_ID, TEST_JWT_SECRET, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{days, draft, insert, now, published, scheduled};
use common::kafka::{publisher, topic, unreachable_publisher};
use common::logs::{LogCapture, capture, capture_json};
use common::venue_stub::{Scripted, VenueStub};
use common::{create_request, json_request, send};

/// Traefik's example trace: trace id, then the caller's span id.
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_SPAN_ID: &str = "00f067aa0ba902b7";
const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

/// The log configuration Event Service reads from these variables.
fn log_config(vars: &[(&str, &str)]) -> eventManagement_api::config::LogConfig {
    let mut map: HashMap<&str, &str> = HashMap::from([
        ("DATABASE_URL", "postgres://u:p@localhost/db"),
        ("JWT_SECRET", "observability-test-secret"),
    ]);
    map.extend(vars.iter().copied());
    AppConfig::from_lookup(|name| map.get(name).map(|v| v.to_string()))
        .unwrap()
        .log
}

// --- Log level filter ------------------------------------------------------------

#[test]
fn default_level_writes_info_and_not_debug() {
    let capture = capture(&log_config(&[]));
    tracing::debug!("hidden debug record");
    tracing::info!("visible info record");

    let messages: Vec<_> = capture
        .logs
        .lines()
        .into_iter()
        .map(|line| line["message"].clone())
        .collect();
    assert_eq!(messages, vec!["visible info record"]);
}

#[test]
fn level_per_target() {
    let capture = capture_json("warn,eventManagement_api=debug");
    tracing::debug!(target: "eventManagement_api::service", "service debug record");
    tracing::info!(target: "another_crate", "other info record");

    let logs = &capture.logs;
    assert_eq!(logs.one("service debug record")["level"], "DEBUG");
    assert!(logs.with_message("other info record").is_empty());
}

#[test]
fn rust_log_does_not_change_what_is_written() {
    let capture = capture(&log_config(&[("RUST_LOG", "trace")]));
    tracing::debug!("debug record under RUST_LOG=trace");
    assert!(capture.logs.lines().is_empty(), "{}", capture.logs.text());
}

// --- Trace ids only inside spans -----------------------------------------------------

#[test]
fn line_outside_a_span_has_no_trace_ids() {
    let capture = capture_json("info");
    tracing::info!("startup record");

    let line = capture.logs.one("startup record");
    assert!(line.get("trace_id").is_none(), "{line}");
    assert!(line.get("span_id").is_none(), "{line}");
}

// --- Helpers for request tests ------------------------------------------------------

/// `method uri` with an optional `traceparent`.
fn request(method: &str, uri: &str, traceparent: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(value) = traceparent {
        builder = builder.header("traceparent", value);
    }
    builder.body(Body::empty()).unwrap()
}

/// A trace id: 32 lowercase hex digits, not all zero.
fn assert_trace_id(value: &Value) -> String {
    let id = value
        .as_str()
        .unwrap_or_else(|| panic!("no trace_id: {value}"));
    assert_eq!(id.len(), 32, "{id}");
    assert!(
        id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
        "{id}"
    );
    assert_ne!(id, "0".repeat(32));
    id.to_string()
}

/// The `request received` and `request completed` lines of the one request.
fn request_lines(logs: &LogCapture) -> (Value, Value) {
    (logs.one("request received"), logs.one("request completed"))
}

/// A draft of the test organizer, and a `PUT /venue` on it that Venue Service
/// answers with `500`: Event Service logs `WARN` and answers `503`.
/// A venue save whose Venue Service calls all answer 503, so `Resilience` logs
/// `venue-service did not answer after retries` at `WARN` in the request's span.
async fn failing_venue_save(db: &TestDb) -> (Router, Request<Body>, VenueStub) {
    let stub = VenueStub::start().await;
    stub.script(&[Scripted::status(503); 3]);
    let app = common::app_with_venue(&db.conn, &stub.url);
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let mut request = json_request(
        "PUT",
        &format!("/api/v1/events/{}/venue", event.id),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        &json!({"venue_id": Uuid::new_v4(), "zones": []}),
    );
    request
        .headers_mut()
        .insert("traceparent", TRACEPARENT.parse().unwrap());
    (app, request, stub)
}

// --- A request continues the caller's trace ------------------------------------------

#[tokio::test]
async fn request_from_traefik_continues_its_trace() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let uri = format!("/api/v1/events/{}", event.id);
    let (status, _) = send(&app, request("GET", &uri, Some(TRACEPARENT))).await;
    assert_eq!(status, StatusCode::OK);

    let (received, completed) = request_lines(&capture.logs);
    for line in [&received, &completed] {
        assert_eq!(line["trace_id"], TRACE_ID, "{line}");
        assert_ne!(line["span_id"], PARENT_SPAN_ID, "{line}");
        assert_eq!(line["span_id"].as_str().unwrap().len(), 16, "{line}");
    }
    assert_eq!(received["span_id"], completed["span_id"]);
}

#[tokio::test]
async fn unsampled_caller_trace_is_still_continued() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let unsampled = format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-00");
    send(&app, request("GET", "/api/v1/events", Some(&unsampled))).await;

    let (received, completed) = request_lines(&capture.logs);
    assert_eq!(received["trace_id"], TRACE_ID);
    assert_eq!(completed["trace_id"], TRACE_ID);
}

// --- A request without a valid trace context starts a new trace ----------------------

#[tokio::test]
async fn requests_without_traceparent_get_new_traces() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    send(&app, request("GET", "/api/v1/events", None)).await;
    send(&app, request("GET", "/api/v1/events", None)).await;

    let completed = capture.logs.with_message("request completed");
    assert_eq!(completed.len(), 2);
    let first = assert_trace_id(&completed[0]["trace_id"]);
    let second = assert_trace_id(&completed[1]["trace_id"]);
    assert_ne!(first, second);
}

#[tokio::test]
async fn invalid_traceparent_is_answered_as_without_it_in_a_new_trace() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let app = common::app(&db.conn);
    let uri = format!("/api/v1/events/{}", event.id);

    let plain = send(&app, request("GET", &uri, None)).await;
    let capture = capture_json("info");
    let traced = send(&app, request("GET", &uri, Some("not-a-trace"))).await;

    assert_eq!(traced, plain);
    let (received, completed) = request_lines(&capture.logs);
    let trace_id = assert_trace_id(&received["trace_id"]);
    assert_eq!(completed["trace_id"], trace_id.as_str());
}

// --- Log lines carry the ids of their span --------------------------------------------

#[tokio::test]
async fn line_written_by_a_handler_carries_the_request_ids() {
    let db = TestDb::new().await;
    let (app, request, _stub) = failing_venue_save(&db).await;

    let capture = capture_json("info");
    let (status, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let warning = capture
        .logs
        .one("venue-service did not answer after retries");
    let completed = capture.logs.one("request completed");
    assert_eq!(warning["level"], "WARN");
    assert_eq!(warning["trace_id"], TRACE_ID);
    assert_eq!(warning["span_id"], completed["span_id"]);
}

// --- Log level does not decide the trace --------------------------------------------

#[tokio::test]
async fn quiet_level_keeps_the_trace() {
    let db = TestDb::new().await;
    let (app, request, _stub) = failing_venue_save(&db).await;

    let capture = capture_json("warn");
    send(&app, request).await;

    let warning = capture
        .logs
        .one("venue-service did not answer after retries");
    assert_eq!(warning["trace_id"], TRACE_ID);
    assert!(capture.logs.with_message("request received").is_empty());
}

// --- Every request is logged when received and when completed ------------------------

#[tokio::test]
async fn event_read_is_logged_with_route_status_and_duration() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let uri = format!("/api/v1/events/{}?unused=query", event.id);
    let (status, _) = send(&app, request("GET", &uri, None)).await;
    assert_eq!(status, StatusCode::OK);

    let (received, completed) = request_lines(&capture.logs);
    assert_eq!(received["level"], "INFO");
    assert_eq!(received["method"], "GET");
    assert_eq!(received["route"], "/api/v1/events/:id");
    assert_eq!(completed["level"], "INFO");
    assert_eq!(completed["status"], 200);
    assert!(completed["duration_ms"].as_u64().is_some(), "{completed}");

    // The raw path and query string are never logged.
    let text = capture.logs.text();
    assert!(!text.contains(&event.id.to_string()), "{text}");
    assert!(!text.contains("unused=query"), "{text}");
}

#[tokio::test]
async fn unknown_route_is_logged_without_a_route() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let (status, _) = send(&app, request("GET", "/nope", None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (received, completed) = request_lines(&capture.logs);
    assert!(received.get("route").is_none(), "{received}");
    assert_eq!(received["method"], "GET");
    assert_eq!(completed["status"], 404);
}

// --- Completed requests are logged by outcome ----------------------------------------

#[tokio::test]
async fn client_error_is_logged_at_info() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let uri = format!("/api/v1/events/{}", Uuid::new_v4());
    let (status, _) = send(&app, request("GET", &uri, None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let completed = capture.logs.one("request completed");
    assert_eq!(completed["level"], "INFO");
    assert_eq!(completed["status"], 404);
}

#[tokio::test]
async fn request_cut_at_the_timeout_is_logged_at_error() {
    let router = api::layers(
        Router::new().route(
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
    );

    let capture = capture_json("info");
    let (status, _) = send(&router, request("GET", "/slow", None)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let completed = capture.logs.one("request completed");
    assert_eq!(completed["level"], "ERROR");
    assert_eq!(completed["status"], 503);
}

// --- Health checks are logged at DEBUG -----------------------------------------------

#[tokio::test]
async fn health_check_writes_nothing_at_the_default_level() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("info");
    let (status, _) = send(&app, request("GET", "/health", Some(TRACEPARENT))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(capture.logs.text(), "");
}

#[tokio::test]
async fn health_check_is_logged_at_debug() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);

    let capture = capture_json("debug");
    send(&app, request("GET", "/health", None)).await;

    let (received, completed) = request_lines(&capture.logs);
    assert_eq!(received["level"], "DEBUG");
    assert_eq!(received["route"], "/health");
    assert_eq!(completed["level"], "DEBUG");
    assert_eq!(completed["status"], 200);
}

// --- Secrets are never logged ------------------------------------------------------------

#[tokio::test]
async fn authenticated_request_logs_no_token_secret_or_body() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let bearer = organizer_bearer(ORGANIZER_ID);
    let token = bearer.trim_start_matches("Bearer ").to_string();
    let name = format!("Secret Show {}", Uuid::new_v4().simple());

    let capture = capture_json("trace");
    let (status, _) = send(&app, create_request(&bearer, &json!({"name": name}))).await;
    assert_eq!(status, StatusCode::CREATED);

    let text = capture.logs.text();
    assert!(text.contains("request completed"), "{text}");
    assert!(!text.contains(&token), "token logged:\n{text}");
    assert!(!text.contains(TEST_JWT_SECRET), "secret logged:\n{text}");
    assert!(!text.contains(&name), "body logged:\n{text}");
}

// --- Venue Service calls (observability-traces, observability-logs) ----------------------

/// A venue save through the real router, with Venue Service at `stub`.
struct VenueSave {
    _db: TestDb,
    app: Router,
    event_id: Uuid,
    venue_id: Uuid,
}

async fn venue_save(stub: &VenueStub) -> VenueSave {
    let db = TestDb::new().await;
    let app = common::app_with_venue(&db.conn, &stub.url);
    let event_id = insert(&db.conn, draft(ORGANIZER_ID)).await.id;
    let venue_id = Uuid::new_v4();
    stub.add_fixture_venue(venue_id);
    VenueSave {
        _db: db,
        app,
        event_id,
        venue_id,
    }
}

impl VenueSave {
    /// `PUT /venue` with these trace headers; returns the status.
    async fn send(&self, traceparent: Option<&str>, tracestate: Option<&str>) -> StatusCode {
        let mut request = json_request(
            "PUT",
            &format!("/api/v1/events/{}/venue", self.event_id),
            Some(&organizer_bearer(ORGANIZER_ID)),
            None,
            &json!({"venue_id": self.venue_id, "zones": []}),
        );
        if let Some(value) = traceparent {
            request
                .headers_mut()
                .insert("traceparent", value.parse().unwrap());
        }
        if let Some(value) = tracestate {
            request
                .headers_mut()
                .insert("tracestate", value.parse().unwrap());
        }
        send(&self.app, request).await.0
    }
}

#[tokio::test]
async fn venue_requests_carry_the_trace_id_and_their_own_span_ids() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;

    let _capture = capture_json("info");
    assert_eq!(save.send(Some(TRACEPARENT), None).await, StatusCode::OK);

    let received = stub.received();
    assert_eq!(received.len(), 2, "{received:?}");
    for request in &received {
        assert_eq!(request.tracestate, None, "{request:?}");
    }
    let parents: Vec<_> = received.iter().map(|r| r.trace_parent()).collect();
    for parent in &parents {
        assert_eq!(parent.trace_id, TRACE_ID);
        assert_eq!(parent.flags, "01");
        assert_ne!(parent.span_id, PARENT_SPAN_ID);
    }
    assert_ne!(parents[0].span_id, parents[1].span_id);
}

#[tokio::test]
async fn venue_call_lines_carry_their_attempts_span_id() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;

    let capture = capture_json("info");
    assert_eq!(save.send(Some(TRACEPARENT), None).await, StatusCode::OK);

    let started = capture.logs.with_message("venue call started");
    let finished = capture.logs.with_message("venue call finished");
    let received = stub.received();
    assert_eq!(started.len(), 2);
    assert_eq!(finished.len(), 2);
    for ((request, started), finished) in received.iter().zip(&started).zip(&finished) {
        let span_id = request.trace_parent().span_id;
        for line in [started, finished] {
            assert_eq!(line["trace_id"], TRACE_ID);
            assert_eq!(line["span_id"], span_id.as_str());
        }
    }
}

#[tokio::test]
async fn retried_venue_request_has_a_new_span_id() {
    let stub = VenueStub::start().await;
    stub.script(&[Scripted::status(503)]);
    let save = venue_save(&stub).await;

    let _capture = capture_json("info");
    assert_eq!(save.send(Some(TRACEPARENT), None).await, StatusCode::OK);

    let received = stub.received();
    assert_eq!(received.len(), 3, "{received:?}");
    assert_eq!(received[0].path, received[1].path);
    let (first, retry) = (received[0].trace_parent(), received[1].trace_parent());
    assert_eq!(first.trace_id, TRACE_ID);
    assert_eq!(retry.trace_id, TRACE_ID);
    assert_ne!(first.span_id, retry.span_id);
}

#[tokio::test]
async fn venue_requests_keep_an_unsampled_callers_decision() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;

    let _capture = capture_json("info");
    let unsampled = format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-00");
    assert_eq!(save.send(Some(&unsampled), None).await, StatusCode::OK);

    for received in stub.received() {
        let parent = received.trace_parent();
        assert_eq!(parent.trace_id, TRACE_ID);
        assert_eq!(parent.flags, "00");
    }
}

#[tokio::test]
async fn venue_requests_carry_the_trace_state() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;

    let _capture = capture_json("info");
    assert_eq!(
        save.send(Some(TRACEPARENT), Some("vendor=value")).await,
        StatusCode::OK
    );

    let received = stub.received();
    assert_eq!(received.len(), 2);
    for request in received {
        assert_eq!(request.tracestate.as_deref(), Some("vendor=value"));
    }
}

/// The `venue call started` and `venue call finished` lines, in order.
fn venue_lines(logs: &LogCapture) -> (Vec<Value>, Vec<Value>) {
    (
        logs.with_message("venue call started"),
        logs.with_message("venue call finished"),
    )
}

#[tokio::test]
async fn successful_venue_save_logs_two_attempts_at_info() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;

    let capture = capture_json("info");
    assert_eq!(save.send(None, None).await, StatusCode::OK);

    let (started, finished) = venue_lines(&capture.logs);
    let templates = ["/venues/{id}", "/venues/{id}/map"];
    assert_eq!(started.len(), 2);
    assert_eq!(finished.len(), 2);
    for ((started, finished), template) in started.iter().zip(&finished).zip(templates) {
        for line in [started, finished] {
            assert_eq!(line["level"], "INFO");
            assert_eq!(line["attempt"], 1);
            assert_eq!(line["url_template"], template);
            assert_eq!(line["venue_id"], save.venue_id.to_string());
        }
        assert_eq!(finished["outcome"], "success");
        assert_eq!(finished["status"], 200);
        assert!(finished.get("error").is_none(), "{finished}");
        assert!(finished["duration_ms"].is_u64(), "{finished}");
    }
}

#[tokio::test]
async fn retry_after_503_logs_both_attempts() {
    let stub = VenueStub::start().await;
    stub.script(&[Scripted::status(503)]);
    let save = venue_save(&stub).await;

    let capture = capture_json("info");
    assert_eq!(save.send(None, None).await, StatusCode::OK);

    let (started, finished) = venue_lines(&capture.logs);
    let venue: Vec<_> = finished
        .iter()
        .filter(|line| line["url_template"] == "/venues/{id}")
        .collect();
    assert_eq!(started.len(), 3);
    assert_eq!(venue.len(), 2);
    assert_eq!(venue[0]["level"], "WARN");
    assert_eq!(venue[0]["attempt"], 1);
    assert_eq!(venue[0]["outcome"], "transient");
    assert_eq!(venue[0]["status"], 503);
    assert_eq!(venue[1]["level"], "INFO");
    assert_eq!(venue[1]["attempt"], 2);
    assert_eq!(venue[1]["outcome"], "success");
}

#[tokio::test]
async fn venue_service_without_an_answer_logs_connection_errors() {
    let db = TestDb::new().await;
    let app = common::app_with_venue(&db.conn, common::NO_VENUE_SERVICE);
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;

    let capture = capture_json("info");
    let (status, _) = send(
        &app,
        json_request(
            "PUT",
            &format!("/api/v1/events/{}/venue", event.id),
            Some(&organizer_bearer(ORGANIZER_ID)),
            None,
            &json!({"venue_id": Uuid::new_v4(), "zones": []}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let (_, finished) = venue_lines(&capture.logs);
    assert_eq!(finished.len(), 3, "one line per attempt");
    for line in finished {
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["outcome"], "transient");
        assert_eq!(line["error"], "connection");
        assert!(line.get("status").is_none(), "{line}");
    }
}

#[tokio::test]
async fn final_answer_is_logged_at_info_as_rejected() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;
    stub.script(&[Scripted::status(404)]);

    let capture = capture_json("info");
    assert_eq!(
        save.send(None, None).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let (_, finished) = venue_lines(&capture.logs);
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0]["level"], "INFO");
    assert_eq!(finished[0]["outcome"], "rejected");
    assert_eq!(finished[0]["status"], 404);
}

#[tokio::test]
async fn server_error_is_logged_at_warn_as_failure_and_not_retried() {
    let stub = VenueStub::start().await;
    let save = venue_save(&stub).await;
    stub.script(&[Scripted::status(500)]);

    let capture = capture_json("info");
    assert_eq!(save.send(None, None).await, StatusCode::SERVICE_UNAVAILABLE);

    let (started, finished) = venue_lines(&capture.logs);
    assert_eq!(started.len(), 1, "not retried");
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0]["level"], "WARN");
    assert_eq!(finished[0]["outcome"], "failure");
    assert_eq!(finished[0]["status"], 500);
}

#[tokio::test]
async fn venue_save_never_logs_the_token() {
    let stub = VenueStub::start().await;
    stub.script(&[Scripted::status(503)]);
    let save = venue_save(&stub).await;
    let token = organizer_bearer(ORGANIZER_ID);
    let bare = token.trim_start_matches("Bearer ").to_string();

    let capture = capture_json("trace");
    assert_eq!(save.send(Some(TRACEPARENT), None).await, StatusCode::OK);

    let text = capture.logs.text();
    assert!(text.contains("venue call finished"), "{text}");
    assert!(!text.contains(&bare), "token logged:\n{text}");
    assert!(!text.contains("version="), "full URL logged:\n{text}");
}

// --- Every Kafka send is logged when started and when finished --------------------------

/// A due event named `name`, published by `drain` outside any span.
async fn published_by_drain(db: &TestDb, name: &str) -> Uuid {
    let now = now();
    let id = insert(
        &db.conn,
        event::Model {
            name: name.to_string(),
            event_starts_at: Some(now + days(29)),
            sale_starts_at: Some(now + days(9)),
            sale_ends_at: Some(now + days(28)),
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await
    .id;
    let repo = PropagationRepository::new(db.conn.clone());
    assert_eq!(publish_job::drain(&repo, 10, 100).await.unwrap(), 1);
    id
}

/// The `kafka send` lines with `message` for the row of `version`.
fn send_lines(logs: &LogCapture, message: &str, version: i64) -> Vec<Value> {
    logs.with_message(message)
        .into_iter()
        .filter(|line| line["version"] == version)
        .collect()
}

#[tokio::test]
async fn kafka_send_is_logged_in_the_edits_trace() {
    let db = TestDb::new().await;
    let id = published_by_drain(&db, "Logged show").await;
    let capture = capture_json("info");

    let edit = json_request(
        "PATCH",
        &format!("/api/v1/events/{id}"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        &json!({"description": "Traced edit"}),
    );
    let mut edit = edit;
    edit.headers_mut()
        .insert("traceparent", TRACEPARENT.parse().unwrap());
    let (status, body) = send(&common::app(&db.conn), edit).await;
    assert_eq!(status, StatusCode::OK);
    let version = body["version"].as_i64().unwrap();
    let topic = topic();
    PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic))
        .await
        .unwrap();

    let started = send_lines(&capture.logs, "kafka send started", version);
    let finished = send_lines(&capture.logs, "kafka send finished", version);
    assert_eq!(started.len(), 1, "{}", capture.logs.text());
    assert_eq!(finished.len(), 1);
    let (started, finished) = (&started[0], &finished[0]);
    for line in [started, finished] {
        assert_eq!(line["trace_id"], TRACE_ID);
        assert_eq!(line["topic"], topic.as_str());
        assert_eq!(line["key"], id.to_string());
        assert_eq!(line["type"], "EventUpdated");
        assert!(line["outbox_id"].is_i64(), "{line}");
    }
    assert_eq!(started["level"], "INFO");
    assert_eq!(started["span_id"], finished["span_id"]);
    assert_eq!(finished["level"], "INFO");
    assert_eq!(finished["outcome"], "acked");
    assert!(finished["partition"].is_i64(), "{finished}");
    assert!(finished["offset"].is_i64(), "{finished}");
    assert!(finished["duration_ms"].is_u64(), "{finished}");
    assert!(finished.get("error").is_none(), "{finished}");
}

#[tokio::test]
async fn unreachable_broker_is_logged_at_warn_as_failed() {
    let db = TestDb::new().await;
    published_by_drain(&db, "Unsent show").await;
    let capture = capture_json("info");

    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &unreachable_publisher(&topic()))
        .await
        .unwrap();
    assert!(run.failed);

    let finished = capture.logs.one("kafka send finished");
    assert_eq!(finished["level"], "WARN");
    assert_eq!(finished["outcome"], "failed");
    assert!(finished["error"].is_string(), "{finished}");
    assert!(finished.get("offset").is_none(), "{finished}");
    assert!(finished.get("partition").is_none(), "{finished}");
}

#[tokio::test]
async fn kafka_send_never_logs_the_payload() {
    let db = TestDb::new().await;
    let marker = format!("Payload marker {}", Uuid::new_v4().simple());
    published_by_drain(&db, &marker).await;

    let capture = capture_json("trace");
    PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic()))
        .await
        .unwrap();

    let text = capture.logs.text();
    assert!(text.contains("kafka send finished"), "{text}");
    assert!(!text.contains(&marker), "payload logged:\n{text}");
}
