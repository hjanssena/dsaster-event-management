//! Propagation health, process, and build metrics over OTLP/HTTP
//! (`observability-metrics` spec, ADR-012).
//!
//! Each test runs against a real PostgreSQL test database, a real Kafka broker
//! where needed, and the real OTLP/HTTP protobuf stub collector (`OtlpStub`).

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use sea_orm::{Database, TransactionTrait};
use serde_json::json;
use tokio::runtime::Handle;
use uuid::Uuid;

use eventManagement_api::api;
use eventManagement_api::config::{
    BreakerConfig, DbConfig, HttpConfig, IdempotencyConfig, MetricsExportConfig, PublishJobConfig,
    RetryConfig,
};
use eventManagement_api::db;
use eventManagement_api::metrics::{self, Metrics};
use eventManagement_api::model::event;
use eventManagement_api::repository::{PropagationRepository, SeaOrmEventRepository};
use eventManagement_api::service::resilience::Resilience;
use eventManagement_api::service::{
    EventService, Hs256TokenVerifier, HttpVenueClient, VenueClient, publish_job,
    token_verifier::INVALID_TOKEN_MESSAGE,
};
use eventManagement_api::{AppState, api::auth::MISSING_TOKEN_MESSAGE};

use common::auth::{
    ORGANIZER_ID, bearer, expired_token, hs512_token, organizer_bearer, organizer_token, secret,
    venue_owner_bearer, wrong_secret_token,
};
use common::db::TestDb;
use common::fixtures::{days, draft, insert, now, published, scheduled, started, zone};
use common::kafka::{publisher, topic, unreachable_publisher};
use common::otlp_stub::{
    MetricKind, OtlpStub, ReceivedMetric, Scripted, fast_retry, metrics_export_to,
};
use common::venue_stub::VenueStub;
use common::{json_request, send};

/// Visibility lead days used across these tests (matches default).
const LEAD_DAYS: u32 = 10;

/// Longest wait for an export to reach the stub (interval is 100 ms).
const DELIVERY: Duration = Duration::from_secs(5);

/// Attribute keys that must never appear on any exported metric (ADR-012).
const FORBIDDEN_ID_ATTRIBUTES: &[&str] = &[
    "event",
    "event_id",
    "organizer",
    "organizer_id",
    "venue",
    "venue_id",
    "key",
    "idempotency_key",
    "outbox_id",
];

/// Inserts a `Scheduled`, unpublished event whose visibility moment has passed
/// (`sale_starts_at` is 5 days ahead, within the 10-day visibility lead window).
async fn insert_due_event(db: &TestDb) -> event::Model {
    let mut ev = scheduled(ORGANIZER_ID);
    ev.sale_starts_at = Some(now() + days(5));
    ev.sale_ends_at = Some(now() + days(20));
    ev.event_starts_at = Some(now() + days(25));
    let ev = insert(&db.conn, ev).await;
    zone(&db.conn, ev.id, "ga", Some(50_000), false).await;
    ev
}

fn latest_metric<'a>(metrics: &'a [ReceivedMetric], name: &str) -> Option<&'a ReceivedMetric> {
    metrics.iter().rev().find(|m| m.name == name)
}

fn latest_u64(metrics: &[ReceivedMetric], name: &str) -> Option<u64> {
    latest_metric(metrics, name)?.points.first()?.as_u64()
}

fn latest_f64(metrics: &[ReceivedMetric], name: &str) -> Option<f64> {
    latest_metric(metrics, name)?.points.first()?.as_f64()
}

fn latest_labeled_u64(
    metrics: &[ReceivedMetric],
    name: &str,
    attr_key: &str,
    attr_val: &str,
) -> Option<u64> {
    metrics
        .iter()
        .rev()
        .filter(|m| m.name == name)
        .find_map(|m| {
            m.points
                .iter()
                .find(|p| p.attributes.get(attr_key).map(String::as_str) == Some(attr_val))
                .and_then(|p| p.as_u64())
        })
}

fn assert_no_forbidden_id_attributes(metrics: &[ReceivedMetric]) {
    for metric in metrics {
        for point in &metric.points {
            for key in point.attributes.keys() {
                assert!(
                    !FORBIDDEN_ID_ATTRIBUTES.contains(&key.as_str()),
                    "metric {} has forbidden id attribute {:?}",
                    metric.name,
                    key
                );
            }
        }
    }
}

/// Builds the real Axum router wired to `metrics` handles, matching `main.rs`.
fn app_with_metrics(conn: &sea_orm::DatabaseConnection, metrics: &Metrics) -> axum::Router {
    let repo = Arc::new(SeaOrmEventRepository::new(conn.clone()));
    let venue_client: Arc<dyn VenueClient> = Arc::new(HttpVenueClient::new(
        common::NO_VENUE_SERVICE.to_string(),
        Duration::from_secs(2),
        Resilience::with_metrics(
            "venue-service",
            common::venue_stub::test_retry(),
            common::venue_stub::test_breaker(),
            metrics.resilience_handle(),
        ),
    ));
    let event_service = Arc::new(EventService::with_metrics(
        repo,
        common::PAGINATION,
        common::VISIBILITY_LEAD_DAYS,
        common::IDEMPOTENCY_KEY_TTL,
        venue_client,
        metrics.event_handle(),
        metrics.db_handle(),
    ));
    let token_verifier = Arc::new(Hs256TokenVerifier::with_metrics(
        &secret(),
        metrics.auth_handle(),
    ));
    let state = AppState {
        db: conn.clone(),
        event_service,
        token_verifier,
        auth_metrics: metrics.auth_handle(),
        ticket_db: None,
        search_db: None,
    };
    api::build_router(
        state,
        &HttpConfig {
            request_timeout: Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

async fn shutdown_metrics(m: Metrics) -> Result<(), String> {
    tokio::task::spawn_blocking(move || m.shutdown())
        .await
        .unwrap()
}

#[tokio::test]
async fn outbox_gauges_reflect_kafka_outage_and_recovery() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());

    // Create 2 due events and publish them so 2 unsent rows wait in `outbox`.
    insert_due_event(&db).await;
    insert_due_event(&db).await;
    assert_eq!(publish_job::drain(&repo, LEAD_DAYS, 10).await.unwrap(), 2);

    // Simulate a Kafka outage: relay attempts to send and fails, leaving 2 unsent rows.
    let real_topic = topic();
    let outage = unreachable_publisher(&real_topic);
    let run = repo.relay_batch(10, &outage).await.unwrap();
    assert!(run.failed);
    assert_eq!(run.sent, 0);

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        repo.clone(),
        LEAD_DAYS,
        Handle::current(),
    );

    // Wait for an export showing 2 unsent rows with positive oldest age.
    let received = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_u64(ms, "outbox.unsent") == Some(2)
                && latest_f64(ms, "outbox.oldest_unsent.age").is_some_and(|age| age > 0.0)
        })
        .await;
    assert_eq!(latest_u64(&received, "outbox.unsent"), Some(2));
    assert!(latest_f64(&received, "outbox.oldest_unsent.age").unwrap() > 0.0);

    // Deliver both rows to real Kafka so `outbox` empties.
    let kafka = publisher(&real_topic);
    let delivered = repo.relay_batch(10, &kafka).await.unwrap();
    assert!(!delivered.failed);
    assert_eq!(delivered.sent, 2);

    // Wait for a subsequent export showing both gauges back to 0.
    let after = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_u64(ms, "outbox.unsent") == Some(0)
                && latest_f64(ms, "outbox.oldest_unsent.age") == Some(0.0)
        })
        .await;
    assert_eq!(latest_u64(&after, "outbox.unsent"), Some(0));
    assert_eq!(latest_f64(&after, "outbox.oldest_unsent.age"), Some(0.0));

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn publish_job_counter_and_due_gauge() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());

    // Seed 4 due events; batch_size = 3 publishes 3 and leaves 1 due unpublished.
    for _ in 0..4 {
        insert_due_event(&db).await;
    }

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        repo.clone(),
        LEAD_DAYS,
        Handle::current(),
    );

    let job = PublishJobConfig {
        visibility_lead_days: LEAD_DAYS,
        interval: Duration::from_secs(60),
        batch_size: 3,
    };
    let idempotency = IdempotencyConfig {
        key_ttl: Duration::from_secs(24 * 3600),
    };

    let published =
        publish_job::run_once_with_metrics(&repo, &job, &idempotency, &exporter.publish_handle())
            .await
            .unwrap();
    assert_eq!(published, 3);

    let received = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_u64(ms, "publish_job.events.published") == Some(3)
                && latest_u64(ms, "publish_job.due") == Some(1)
        })
        .await;
    assert_eq!(
        latest_u64(&received, "publish_job.events.published"),
        Some(3)
    );
    assert_eq!(latest_u64(&received, "publish_job.due"), Some(1));

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn service_info_version_cardinality_and_no_duplicates() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());
    insert_due_event(&db).await;

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        repo.clone(),
        LEAD_DAYS,
        Handle::current(),
    );

    assert_eq!(
        publish_job::drain_with_metrics(&repo, LEAD_DAYS, 10, &exporter.publish_handle())
            .await
            .unwrap(),
        1
    );

    let received = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_metric(ms, "service.info").is_some()
                && latest_metric(ms, "publish_job.events.published").is_some()
        })
        .await;

    // 1. service.info = 1 with crate version and resource service.name.
    let info = latest_metric(&received, "service.info").unwrap();
    assert_eq!(info.service_name.as_deref(), Some("event-management"));
    assert_eq!(info.kind, MetricKind::Gauge);
    assert_eq!(info.points.len(), 1);
    assert_eq!(info.points[0].as_u64(), Some(1));
    assert_eq!(
        info.points[0]
            .attributes
            .get("service.version")
            .map(String::as_str),
        Some(env!("CARGO_PKG_VERSION"))
    );

    // 2. Cardinality rule: zero ID attributes on any exported series.
    for metric in &received {
        for point in &metric.points {
            for key in point.attributes.keys() {
                assert!(
                    !FORBIDDEN_ID_ATTRIBUTES.contains(&key.as_str()),
                    "metric {} has forbidden id attribute {:?}",
                    metric.name,
                    key
                );
            }
        }
        // 3. No duplicates of Tempo span metrics.
        assert_ne!(
            metric.kind,
            MetricKind::Histogram,
            "unexpected histogram metric {}",
            metric.name
        );
        assert!(
            !metric.name.contains("http.server.request.duration")
                && !metric.name.contains("outbox.sent")
                && !metric.name.contains("outbox.failed"),
            "unexpected duplicate metric {}",
            metric.name
        );
    }

    // 4. On Linux (where /proc/self exists), process CPU and memory are exported.
    if cfg!(target_os = "linux") {
        let cpu = latest_metric(&received, "process.cpu.time")
            .expect("process.cpu.time should be exported on Linux");
        let modes: Vec<&str> = cpu
            .points
            .iter()
            .filter_map(|p| p.attributes.get("cpu.mode").map(String::as_str))
            .collect();
        assert!(modes.contains(&"user"), "missing user cpu.mode: {modes:?}");
        assert!(
            modes.contains(&"system"),
            "missing system cpu.mode: {modes:?}"
        );

        let mem = latest_u64(&received, "process.memory.usage")
            .expect("process.memory.usage should be exported on Linux");
        assert!(mem > 0, "expected positive RSS bytes, got {mem}");
    }

    // 5. Request path and content type match OTLP/HTTP protobuf.
    let reqs = stub.requests();
    assert!(reqs.iter().any(|r| {
        r.method == "POST"
            && r.path == "/v1/metrics"
            && r.content_type.as_deref() == Some("application/x-protobuf")
            && r.status == 200
    }));

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn no_endpoint_exports_nothing_and_disables_reader() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());

    let export = MetricsExportConfig {
        endpoint: None,
        service_name: "event-management".to_string(),
        timeout: Duration::from_secs(1),
        interval: Duration::from_millis(50),
    };
    let exporter = metrics::build(&export, &fast_retry(), repo, LEAD_DAYS, Handle::current());
    assert!(!exporter.is_enabled());
    exporter.publish_handle().record_published(3);
    tokio::time::sleep(Duration::from_millis(150)).await;
    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn failed_metric_export_retries_and_succeeds() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());

    let stub = OtlpStub::start();
    stub.script(&[Scripted::status(503)]);

    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        repo,
        LEAD_DAYS,
        Handle::current(),
    );

    stub.wait_for_metrics(DELIVERY, |ms| latest_metric(ms, "service.info").is_some())
        .await;

    let statuses: Vec<u16> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v1/metrics")
        .map(|r| r.status)
        .collect();
    assert!(
        statuses.len() >= 2 && statuses[0] == 503 && statuses.contains(&200),
        "expected 503 followed by 200 retry, got {statuses:?}"
    );

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn circuit_breaker_state_and_resilience_retries_are_exported() {
    let db = TestDb::new().await;
    let repo = PropagationRepository::new(db.conn.clone());
    let venue = VenueStub::start().await;
    let venue_id = Uuid::new_v4();
    venue.add_fixture_venue(venue_id);

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        repo,
        LEAD_DAYS,
        Handle::current(),
    );

    let client = HttpVenueClient::new(
        venue.url.clone(),
        Duration::from_secs(2),
        Resilience::with_metrics(
            "venue-service",
            RetryConfig {
                max_attempts: 2,
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(5),
            },
            BreakerConfig {
                failure_threshold: 2,
                open_duration: Duration::from_millis(300),
            },
            exporter.resilience_handle(),
        ),
    );
    let token = organizer_token(ORGANIZER_ID);

    // 1. Breaker starts closed (0).
    let initial = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "circuit_breaker.state", "dependency", "venue-service")
                == Some(0)
        })
        .await;
    assert_eq!(
        latest_labeled_u64(
            &initial,
            "circuit_breaker.state",
            "dependency",
            "venue-service"
        ),
        Some(0)
    );

    // 2. A 503 followed by 200 retries once, incrementing resilience.retries by 1.
    venue.script(&[Scripted::status(503)]);
    client.latest_map(venue_id, &token).await.unwrap();
    let after_retry = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "resilience.retries", "dependency", "venue-service") == Some(1)
        })
        .await;
    assert_eq!(
        latest_labeled_u64(
            &after_retry,
            "resilience.retries",
            "dependency",
            "venue-service"
        ),
        Some(1)
    );

    // 3. Two consecutive 500s hit failure_threshold = 2 and open the breaker (2).
    venue.script(&[Scripted::status(500), Scripted::status(500)]);
    assert!(client.latest_map(venue_id, &token).await.is_err());
    assert!(client.latest_map(venue_id, &token).await.is_err());
    let opened = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "circuit_breaker.state", "dependency", "venue-service")
                == Some(2)
        })
        .await;
    assert_eq!(
        latest_labeled_u64(
            &opened,
            "circuit_breaker.state",
            "dependency",
            "venue-service"
        ),
        Some(2)
    );

    // 4. After open_duration elapses and a trial succeeds, breaker returns to closed (0).
    tokio::time::sleep(Duration::from_millis(350)).await;
    client.latest_map(venue_id, &token).await.unwrap();
    let closed = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "circuit_breaker.state", "dependency", "venue-service")
                == Some(0)
        })
        .await;
    assert_eq!(
        latest_labeled_u64(
            &closed,
            "circuit_breaker.state",
            "dependency",
            "venue-service"
        ),
        Some(0)
    );
    assert_no_forbidden_id_attributes(&closed);

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn db_pool_connections_and_acquire_timeouts_are_exported() {
    let db = TestDb::new().await;

    // A real 1-connection pool with a short acquire timeout so we can saturate it.
    let mut options = db::connect_options(
        db.url(),
        &DbConfig {
            pool_acquire_timeout: Duration::from_millis(80),
            statement_timeout: Duration::from_secs(5),
        },
    );
    options.max_connections(1).sqlx_logging(false);
    let tight_conn = Database::connect(options).await.unwrap();

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        PropagationRepository::new(tight_conn.clone()),
        LEAD_DAYS,
        Handle::current(),
    );

    // 1. Both idle and used pool gauges are exported.
    let pool_metrics = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "db.pool.connections", "state", "idle").is_some()
                && latest_labeled_u64(ms, "db.pool.connections", "state", "used").is_some()
        })
        .await;
    assert!(latest_labeled_u64(&pool_metrics, "db.pool.connections", "state", "idle").is_some());
    assert!(latest_labeled_u64(&pool_metrics, "db.pool.connections", "state", "used").is_some());

    // 2. Hold the single connection in a transaction; a request times out acquiring
    //    from the pool (503) and increments db.pool.acquire_timeouts.
    let app = app_with_metrics(&tight_conn, &exporter);
    let txn = tight_conn.begin().await.unwrap();
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v1/events")
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, _) = send(&app, req).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    txn.rollback().await.unwrap();

    let after = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_u64(ms, "db.pool.acquire_timeouts").is_some_and(|n| n >= 1)
        })
        .await;
    assert!(latest_u64(&after, "db.pool.acquire_timeouts").unwrap() >= 1);
    assert_no_forbidden_id_attributes(&after);

    shutdown_metrics(exporter).await.unwrap();
    tight_conn.close().await.unwrap();
}

#[tokio::test]
async fn event_edit_rejections_are_counted_by_reason() {
    let db = TestDb::new().await;
    let locked_ev = insert(&db.conn, started(ORGANIZER_ID)).await;
    let draft_ev = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let other_ev = insert(&db.conn, draft(Uuid::new_v4())).await;

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        PropagationRepository::new(db.conn.clone()),
        LEAD_DAYS,
        Handle::current(),
    );
    let app = app_with_metrics(&db.conn, &exporter);
    let owner = organizer_bearer(ORGANIZER_ID);
    let venue_owner = venue_owner_bearer();

    // 409 locked
    let (status, _) = send(
        &app,
        json_request(
            "PATCH",
            &format!("/api/v1/events/{}", locked_ev.id),
            Some(&owner),
            None,
            &json!({"description": "too late"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 422 validation
    let (status, _) = send(
        &app,
        json_request(
            "PATCH",
            &format!("/api/v1/events/{}", draft_ev.id),
            Some(&owner),
            None,
            &json!({"name": "   "}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // 404 not_found (another organizer's event)
    let (status, _) = send(
        &app,
        json_request(
            "PATCH",
            &format!("/api/v1/events/{}", other_ev.id),
            Some(&owner),
            None,
            &json!({"description": "not mine"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 403 forbidden (non-organizer role)
    let (status, _) = send(
        &app,
        json_request(
            "PATCH",
            &format!("/api/v1/events/{}", draft_ev.id),
            Some(&venue_owner),
            None,
            &json!({"description": "wrong role"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Read rejections (404 / 403) must NOT increment events.edits_rejected.
    let read_missing = axum::http::Request::builder()
        .method("GET")
        .uri(format!("/api/v1/events/{}", Uuid::new_v4()))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(send(&app, read_missing).await.0, StatusCode::NOT_FOUND);
    let read_forbidden = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v1/events/mine")
        .header("authorization", &venue_owner)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(send(&app, read_forbidden).await.0, StatusCode::FORBIDDEN);

    let received = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "events.edits_rejected", "reason", "locked") == Some(1)
                && latest_labeled_u64(ms, "events.edits_rejected", "reason", "validation")
                    == Some(1)
                && latest_labeled_u64(ms, "events.edits_rejected", "reason", "not_found") == Some(1)
                && latest_labeled_u64(ms, "events.edits_rejected", "reason", "forbidden") == Some(1)
        })
        .await;
    assert_eq!(
        latest_labeled_u64(&received, "events.edits_rejected", "reason", "locked"),
        Some(1)
    );
    assert_eq!(
        latest_labeled_u64(&received, "events.edits_rejected", "reason", "validation"),
        Some(1)
    );
    assert_eq!(
        latest_labeled_u64(&received, "events.edits_rejected", "reason", "not_found"),
        Some(1)
    );
    assert_eq!(
        latest_labeled_u64(&received, "events.edits_rejected", "reason", "forbidden"),
        Some(1)
    );
    assert_no_forbidden_id_attributes(&received);

    shutdown_metrics(exporter).await.unwrap();
}

#[tokio::test]
async fn auth_rejections_are_counted_by_reason_and_anonymous_reads_are_excluded() {
    let db = TestDb::new().await;
    let public_ev = insert(&db.conn, published(ORGANIZER_ID, 5)).await;

    let stub = OtlpStub::start();
    let exporter = metrics::build(
        &metrics_export_to(&stub.url),
        &fast_retry(),
        PropagationRepository::new(db.conn.clone()),
        LEAD_DAYS,
        Handle::current(),
    );
    let app = app_with_metrics(&db.conn, &exporter);

    let cases = [
        (
            Some(bearer(&expired_token(ORGANIZER_ID))),
            INVALID_TOKEN_MESSAGE,
        ),
        (
            Some(bearer(&wrong_secret_token(ORGANIZER_ID))),
            INVALID_TOKEN_MESSAGE,
        ),
        (
            Some(bearer(&hs512_token(ORGANIZER_ID))),
            INVALID_TOKEN_MESSAGE,
        ),
        (Some(bearer("not-a-jwt")), INVALID_TOKEN_MESSAGE),
        (None, MISSING_TOKEN_MESSAGE),
    ];

    for (auth_header, expected_message) in cases {
        let mut req = axum::http::Request::builder()
            .method("GET")
            .uri("/api/v1/events/mine");
        if let Some(header) = auth_header {
            req = req.header("authorization", header);
        }
        let (status, body) = send(&app, req.body(axum::body::Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], expected_message);
    }

    // Anonymous read on a public endpoint must not count as auth.rejected{reason="missing"}.
    let anon = axum::http::Request::builder()
        .method("GET")
        .uri(format!("/api/v1/events/{}", public_ev.id))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(send(&app, anon).await.0, StatusCode::OK);

    let received = stub
        .wait_for_metrics(DELIVERY, |ms| {
            latest_labeled_u64(ms, "auth.rejected", "reason", "expired") == Some(1)
                && latest_labeled_u64(ms, "auth.rejected", "reason", "bad_signature") == Some(1)
                && latest_labeled_u64(ms, "auth.rejected", "reason", "bad_alg") == Some(1)
                && latest_labeled_u64(ms, "auth.rejected", "reason", "malformed") == Some(1)
                && latest_labeled_u64(ms, "auth.rejected", "reason", "missing") == Some(1)
        })
        .await;
    for reason in [
        "expired",
        "bad_signature",
        "bad_alg",
        "malformed",
        "missing",
    ] {
        assert_eq!(
            latest_labeled_u64(&received, "auth.rejected", "reason", reason),
            Some(1),
            "unexpected auth.rejected count for reason={reason}"
        );
    }
    assert_no_forbidden_id_attributes(&received);

    shutdown_metrics(exporter).await.unwrap();
}
