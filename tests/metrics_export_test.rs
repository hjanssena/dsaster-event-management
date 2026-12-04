//! Propagation health, process, and build metrics over OTLP/HTTP
//! (`observability-metrics` spec, ADR-012).
//!
//! Each test runs against a real PostgreSQL test database, a real Kafka broker
//! where needed, and the real OTLP/HTTP protobuf stub collector (`OtlpStub`).

mod common;

use std::time::Duration;

use tokio::runtime::Handle;

use eventManagement_api::config::{IdempotencyConfig, MetricsExportConfig, PublishJobConfig};
use eventManagement_api::metrics::{self, Metrics};
use eventManagement_api::model::event;
use eventManagement_api::repository::PropagationRepository;
use eventManagement_api::service::publish_job;

use common::auth::ORGANIZER_ID;
use common::db::TestDb;
use common::fixtures::{days, insert, now, scheduled, zone};
use common::kafka::{publisher, topic, unreachable_publisher};
use common::otlp_stub::{
    MetricKind, OtlpStub, ReceivedMetric, Scripted, fast_retry, metrics_export_to,
};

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
