//! Publication by requests and the outbox rows each accepted change writes
//! (`event-publication` spec, C6, ADR-003, ADR-004), on a real database.

mod common;

use axum::http::StatusCode;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::model::event::{self, EventStatus};
use eventManagement_api::model::outbox;

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{days, insert, now, published, scheduled, zone};
use common::{create_request, json_request, send};

fn request(method: &str, uri: &str, body: &Value) -> axum::http::Request<axum::body::Body> {
    json_request(
        method,
        uri,
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        body,
    )
}

fn window_body(starts_in_days: i64, ends_in_days: i64) -> Value {
    let now = now();
    json!({
        "starts_at": (now + days(starts_in_days)).to_rfc3339(),
        "ends_at": (now + days(ends_in_days)).to_rfc3339()
    })
}

async fn rows(conn: &sea_orm::DatabaseConnection, event_id: Uuid) -> Vec<outbox::Model> {
    outbox::Entity::find()
        .filter(outbox::Column::EventId.eq(event_id))
        .order_by_asc(outbox::Column::Id)
        .all(conn)
        .await
        .unwrap()
}

/// A complete draft with priced zones whose sales start in `sale_in_days`.
async fn complete_draft(
    conn: &sea_orm::DatabaseConnection,
    sale_in_days: i64,
    version: i32,
) -> event::Model {
    let now = now();
    let event = insert(
        conn,
        event::Model {
            status: EventStatus::Draft,
            version,
            event_starts_at: Some(now + days(40)),
            sale_starts_at: Some(now + days(sale_in_days)),
            sale_ends_at: Some(now + days(39)),
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await;
    zone(conn, event.id, "z-pit", Some(65000), false).await;
    event
}

// --- Unpublished events write no outbox rows ---------------------------------

#[tokio::test]
async fn draft_edits_write_no_rows() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let (_, created) = send(
        &app,
        create_request(
            &organizer_bearer(ORGANIZER_ID),
            &json!({"name": "Show", "event_starts_at": (now() + days(30)).to_rfc3339()}),
        ),
    )
    .await;
    let id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let (status, _) = send(
        &app,
        request(
            "PATCH",
            &format!("/api/v1/events/{id}"),
            &json!({"artist": "Band"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app,
        request(
            "PUT",
            &format!("/api/v1/events/{id}/sales-window"),
            &window_body(5, 20),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(rows(&db.conn, id).await.is_empty());
}

#[tokio::test]
async fn scheduling_before_the_visibility_moment_publishes_nothing() {
    let db = TestDb::new().await;
    let event = complete_draft(&db.conn, 11, 1).await;
    let (status, body) = send(
        &common::app(&db.conn),
        request(
            "POST",
            &format!("/api/v1/events/{}/schedule", event.id),
            &Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["published_at"].is_null());
    assert!(rows(&db.conn, event.id).await.is_empty());
}

// --- A request publishes at the visibility moment -----------------------------

#[tokio::test]
async fn scheduling_inside_the_lead_time_publishes_once() {
    let db = TestDb::new().await;
    let event = complete_draft(&db.conn, 9, 4).await;
    let (status, body) = send(
        &common::app(&db.conn),
        request(
            "POST",
            &format!("/api/v1/events/{}/schedule", event.id),
            &Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["published_at"].is_string());
    assert_eq!(body["version"], 5);

    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "EventPublished");
    assert_eq!(rows[0].version, 5);
    assert!(rows[0].sent_at.is_none());
}

#[tokio::test]
async fn moving_the_window_inside_the_lead_time_publishes() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    assert!(event.published_at.is_none());
    let (status, body) = send(
        &common::app(&db.conn),
        request(
            "PUT",
            &format!("/api/v1/events/{}/sales-window", event.id),
            &window_body(3, 20),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["published_at"].is_string());
    assert_eq!(body["version"], event.version + 1);

    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "EventPublished");
    assert_eq!(rows[0].version, event.version + 1);
}

// --- Edits of published events write EventUpdated ------------------------------

#[tokio::test]
async fn editing_a_published_event_writes_event_updated() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 30)).await;
    let (status, body) = send(
        &common::app(&db.conn),
        request(
            "PATCH",
            &format!("/api/v1/events/{}", event.id),
            &json!({"description": "New"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "EventUpdated");
    assert_eq!(rows[0].version, event.version + 1);
    assert_eq!(body["version"], event.version + 1);
}

// --- Publication is final ----------------------------------------------------------

#[tokio::test]
async fn moving_the_window_later_keeps_the_event_published() {
    let db = TestDb::new().await;
    let now = now();
    let event = insert(
        &db.conn,
        event::Model {
            event_starts_at: Some(now + days(120)),
            sale_starts_at: Some(now + days(10)),
            sale_ends_at: Some(now + days(20)),
            ..published(ORGANIZER_ID, 120)
        },
    )
    .await;
    let (status, body) = send(
        &common::app(&db.conn),
        request(
            "PUT",
            &format!("/api/v1/events/{}/sales-window", event.id),
            &window_body(40, 50),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["published_at"],
        serde_json::to_value(event.published_at.unwrap()).unwrap()
    );
    let rows = rows(&db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "EventUpdated");
}

// --- Outbox payload holds the full event ---------------------------------------------

#[tokio::test]
async fn payload_is_the_envelope_with_the_event_object() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 30)).await;
    zone(&db.conn, event.id, "z-pit", Some(65000), false).await;
    zone(&db.conn, event.id, "z-upper", Some(30000), false).await;
    zone(&db.conn, event.id, "z-old", Some(1000), true).await;
    let app = common::app(&db.conn);

    let (status, _) = send(
        &app,
        request(
            "PATCH",
            &format!("/api/v1/events/{}", event.id),
            &json!({"description": "New"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, read) = send(
        &app,
        request("GET", &format!("/api/v1/events/{}", event.id), &Value::Null),
    )
    .await;

    let row = rows(&db.conn, event.id).await.remove(0);
    let payload = row.payload;
    assert_eq!(payload["type"], "EventUpdated");
    assert_eq!(payload["event_id"], event.id.to_string());
    assert_eq!(payload["version"], row.version);
    assert!(payload["occurred_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(payload["event"], read);
    assert_eq!(payload["event"]["zones"].as_array().unwrap().len(), 2);
}

// --- Rejected changes write nothing ------------------------------------------------

#[tokio::test]
async fn locked_edit_of_a_published_event_writes_nothing() {
    let db = TestDb::new().await;
    let now = now();
    let event = insert(
        &db.conn,
        event::Model {
            sale_starts_at: Some(now - days(1)),
            sale_ends_at: Some(now + days(5)),
            event_starts_at: Some(now + days(10)),
            ..published(ORGANIZER_ID, 10)
        },
    )
    .await;
    let app = common::app(&db.conn);
    let (status, _) = send(
        &app,
        request(
            "PATCH",
            &format!("/api/v1/events/{}", event.id),
            &json!({"description": "Late"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &app,
        request(
            "PATCH",
            &format!("/api/v1/events/{}", event.id),
            &json!({"name": null}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(rows(&db.conn, event.id).await.is_empty());
}

#[tokio::test]
async fn invalid_edit_of_a_published_event_writes_nothing() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 30)).await;
    let (status, _) = send(
        &common::app(&db.conn),
        request(
            "PATCH",
            &format!("/api/v1/events/{}", event.id),
            &json!({"artist": null}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(rows(&db.conn, event.id).await.is_empty());
}
