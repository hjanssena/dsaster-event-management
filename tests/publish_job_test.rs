//! The scheduled publish job and the key purge on a real database
//! (`event-publication` and `idempotent-create` specs, ADR-003).

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde_json::Value;
use uuid::Uuid;

use eventManagement_api::config::{IdempotencyConfig, PublishJobConfig};
use eventManagement_api::model::{event, outbox};
use eventManagement_api::repository::PropagationRepository;
use eventManagement_api::service::publish_job::{drain, run_once};

use common::auth::ORGANIZER_ID;
use common::db::TestDb;
use common::fixtures::{days, draft, insert, now, published, scheduled, zone};
use common::logs::capture_json;
use common::trace::stored_parent;
use common::{json_request, send};

const LEAD_DAYS: u32 = 10;

/// A `Scheduled`, unpublished event whose sales start in `sale_in_days`.
fn scheduled_in(sale_in_days: i64) -> event::Model {
    let now = now();
    event::Model {
        event_starts_at: Some(now + days(sale_in_days + 20)),
        sale_starts_at: Some(now + days(sale_in_days)),
        sale_ends_at: Some(now + days(sale_in_days + 19)),
        ..scheduled(ORGANIZER_ID)
    }
}

async fn rows(conn: &DatabaseConnection, event_id: Uuid) -> Vec<outbox::Model> {
    outbox::Entity::find()
        .filter(outbox::Column::EventId.eq(event_id))
        .all(conn)
        .await
        .unwrap()
}

async fn stored(conn: &DatabaseConnection, id: Uuid) -> event::Model {
    event::Entity::find_by_id(id)
        .one(conn)
        .await
        .unwrap()
        .unwrap()
}

// --- The publish job publishes at the visibility moment ---------------------------

#[tokio::test]
async fn due_event_is_published_with_its_full_state() {
    let db = TestDb::new().await;
    let mut event = scheduled_in(9);
    event.version = 3;
    let event = insert(&db.conn, event).await;
    zone(&db.conn, event.id, "z-pit", Some(65000), false).await;
    let repo = PropagationRepository::new(db.conn.clone());

    assert_eq!(drain(&repo, LEAD_DAYS, 100).await.unwrap(), 1);

    let after = stored(&db.conn, event.id).await;
    assert!(after.published_at.is_some());
    assert_eq!(after.version, 4);
    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "EventPublished");
    assert_eq!(rows[0].version, 4);
    assert_eq!(rows[0].payload["type"], "EventPublished");

    let (status, read) = send(
        &common::app(&db.conn),
        json_request(
            "GET",
            &format!("/api/v1/events/{}", event.id),
            None,
            None,
            &Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows[0].payload["event"], read);
}

#[tokio::test]
async fn not_yet_visible_drafts_and_published_events_are_left_alone() {
    let db = TestDb::new().await;
    let early = insert(&db.conn, scheduled_in(11)).await;
    let draft = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let already = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let repo = PropagationRepository::new(db.conn.clone());

    assert_eq!(drain(&repo, LEAD_DAYS, 100).await.unwrap(), 0);
    for event in [early, draft, already] {
        assert_eq!(stored(&db.conn, event.id).await, event);
        assert!(rows(&db.conn, event.id).await.is_empty());
    }
}

// --- Late events are still published ----------------------------------------------

#[tokio::test]
async fn event_whose_sales_opened_during_an_outage_is_published() {
    let db = TestDb::new().await;
    let now = now();
    let late = insert(
        &db.conn,
        event::Model {
            event_starts_at: Some(now + days(10)),
            sale_starts_at: Some(now - days(1)),
            sale_ends_at: Some(now + days(5)),
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await;
    let repo = PropagationRepository::new(db.conn.clone());
    assert_eq!(drain(&repo, LEAD_DAYS, 100).await.unwrap(), 1);
    assert!(stored(&db.conn, late.id).await.published_at.is_some());
    assert_eq!(rows(&db.conn, late.id).await[0].kind, "EventPublished");
}

// --- Job batches ---------------------------------------------------------------------

#[tokio::test]
async fn a_run_publishes_at_most_one_batch_and_a_backlog_drains_without_waiting() {
    let db = TestDb::new().await;
    for day in 1..=5 {
        insert(&db.conn, scheduled_in(day)).await;
    }
    let repo = PropagationRepository::new(db.conn.clone());
    let job = PublishJobConfig {
        visibility_lead_days: LEAD_DAYS,
        interval: Duration::from_secs(3600),
        batch_size: 2,
    };
    let idempotency = IdempotencyConfig {
        key_ttl: Duration::from_secs(24 * 3600),
    };

    assert_eq!(run_once(&repo, &job, &idempotency).await.unwrap(), 2);

    // The spawned job starts the next run at once after a full batch: with an hour
    // between runs, the remaining 3 are only published that way.
    let handle = eventManagement_api::service::publish_job::spawn(
        repo,
        job,
        idempotency,
        eventManagement_api::metrics::PublishMetrics::noop(),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let count = outbox::Entity::find().all(&db.conn).await.unwrap().len();
        if count == 5 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{count} of 5 published"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    handle.abort();
}

// --- Each event is published once by any number of jobs ------------------------------

#[tokio::test]
async fn two_jobs_at_once_publish_each_event_once() {
    let db = TestDb::new().await;
    let mut ids = Vec::new();
    for day in 1..=10 {
        ids.push(insert(&db.conn, scheduled_in(day)).await.id);
    }
    let first = PropagationRepository::new(db.conn.clone());
    let second = PropagationRepository::new(db.conn.clone());

    let (a, b) = tokio::join!(
        drain(&first, LEAD_DAYS, 100),
        drain(&second, LEAD_DAYS, 100)
    );
    assert_eq!(a.unwrap() + b.unwrap(), 10);
    for id in ids {
        let rows = rows(&db.conn, id).await;
        assert_eq!(rows.len(), 1, "{id}");
        assert_eq!(rows[0].kind, "EventPublished");
    }
}

// --- Expired keys are purged ----------------------------------------------------------

#[tokio::test]
async fn expired_idempotency_keys_are_purged() {
    let db = TestDb::new().await;
    let (old, fresh) = (Uuid::new_v4(), Uuid::new_v4());
    for (key, age) in [(old, "25 hours"), (fresh, "1 hour")] {
        db.conn
            .execute_unprepared(&format!(
                "INSERT INTO idempotency_keys (organizer_id, key, request_hash, response_status, response_body, created_at) \
                 VALUES ('{ORGANIZER_ID}', '{key}', 'h', 201, '{{}}', now() - interval '{age}')"
            ))
            .await
            .unwrap();
    }
    let repo = PropagationRepository::new(db.conn.clone());
    let job = PublishJobConfig {
        visibility_lead_days: LEAD_DAYS,
        interval: Duration::from_secs(60),
        batch_size: 100,
    };
    let idempotency = IdempotencyConfig {
        key_ttl: Duration::from_secs(24 * 3600),
    };
    run_once(&repo, &job, &idempotency).await.unwrap();

    let remaining: Vec<String> = db
        .conn
        .query_all(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT key::text AS key FROM idempotency_keys".to_string(),
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String>("", "key").unwrap())
        .collect();
    assert_eq!(remaining, vec![fresh.to_string()]);
}

// --- Outbox rows keep the trace context of their writer (observability-traces) ----

#[tokio::test]
async fn row_published_by_the_job_carries_the_job_runs_trace() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, scheduled_in(9)).await;
    let repo = PropagationRepository::new(db.conn.clone());
    let job = PublishJobConfig {
        visibility_lead_days: LEAD_DAYS,
        interval: Duration::from_secs(60),
        batch_size: 100,
    };
    let idempotency = IdempotencyConfig {
        key_ttl: Duration::from_secs(24 * 3600),
    };

    let capture = capture_json("info");
    assert_eq!(run_once(&repo, &job, &idempotency).await.unwrap(), 1);

    let line = capture.logs.one(&format!(
        "Published event {} at its visibility moment",
        event.id
    ));
    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    let parent = stored_parent(&rows[0]);
    assert_eq!(line["trace_id"], parent.trace_id.as_str());
    assert_eq!(line["span_id"], parent.span_id.as_str());
    assert_eq!(parent.flags, "01");
}
