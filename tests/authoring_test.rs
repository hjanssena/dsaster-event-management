//! Event authoring through the real router on a real database (`event-authoring`
//! spec, C1, C3, C4, C5). Venues and zones come from fixtures until zones can be
//! saved through the API.

mod common;

use axum::http::StatusCode;
use chrono::Duration;
use sea_orm::{ConnectionTrait, EntityTrait};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::model::event::{self, EventStatus};

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{days, draft, insert, now, scheduled, zone};
use common::{create_request, event_count, json_request, send};

fn patch(id: Uuid, body: &Value) -> axum::http::Request<axum::body::Body> {
    json_request(
        "PATCH",
        &format!("/api/v1/events/{id}"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        body,
    )
}

fn window(id: Uuid, body: &Value) -> axum::http::Request<axum::body::Body> {
    json_request(
        "PUT",
        &format!("/api/v1/events/{id}/sales-window"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        body,
    )
}

fn window_body(
    starts: chrono::DateTime<chrono::Utc>,
    ends: chrono::DateTime<chrono::Utc>,
) -> Value {
    json!({"starts_at": starts.to_rfc3339(), "ends_at": ends.to_rfc3339()})
}

/// A scheduled event whose sales opened yesterday.
fn opened(organizer_id: Uuid) -> event::Model {
    let now = now();
    event::Model {
        sale_starts_at: Some(now - days(1)),
        sale_ends_at: Some(now + days(5)),
        event_starts_at: Some(now + days(10)),
        ..scheduled(organizer_id)
    }
}

async fn stored(conn: &sea_orm::DatabaseConnection, id: Uuid) -> event::Model {
    event::Entity::find_by_id(id)
        .one(conn)
        .await
        .unwrap()
        .unwrap()
}

// ==================== Create a draft ====================

#[tokio::test]
async fn create_with_name_only() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let (status, body) = send(
        &app,
        create_request(
            &organizer_bearer(ORGANIZER_ID),
            &json!({"name": "Night Show"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["status"], "Draft");
    assert_eq!(body["version"], 1);
    assert_eq!(body["organizer_id"], ORGANIZER_ID.to_string());
    assert_eq!(body["name"], "Night Show");
    for field in [
        "artist",
        "tour",
        "event_starts_at",
        "venue_id",
        "sales_window",
        "published_at",
    ] {
        assert!(body[field].is_null(), "{field}");
    }
    assert_eq!(body["support_acts"], json!([]));
    assert_eq!(body["zones"], json!([]));
}

#[tokio::test]
async fn create_with_show_details() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let request = json!({
        "name": "Night Show",
        "artist": "Headliner",
        "tour": "World Tour",
        "support_acts": ["Second", "First"],
        "event_starts_at": "2099-07-15T20:00:00-06:00",
        "doors_open_at": "2099-07-15T18:30:00-06:00",
        "description": "One night only.",
        "poster_url": "https://cdn.example.com/poster.jpg"
    });
    let (status, body) = send(
        &app,
        create_request(&organizer_bearer(ORGANIZER_ID), &request),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["artist"], "Headliner");
    assert_eq!(body["tour"], "World Tour");
    assert_eq!(body["support_acts"], json!(["Second", "First"]));
    assert_eq!(body["event_starts_at"], "2099-07-16T02:00:00Z");
    assert_eq!(body["doors_open_at"], "2099-07-16T00:30:00Z");
    assert_eq!(body["description"], "One night only.");
    assert_eq!(body["poster_url"], "https://cdn.example.com/poster.jpg");

    // The draft is stored and readable by its owner.
    let id = body["id"].as_str().unwrap();
    let (status, read) = send(
        &app,
        common::json_request(
            "GET",
            &format!("/api/v1/events/{id}"),
            Some(&organizer_bearer(ORGANIZER_ID)),
            None,
            &serde_json::Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read, body);
}

#[tokio::test]
async fn create_without_name_is_422() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let (status, body) = send(
        &app,
        create_request(&organizer_bearer(ORGANIZER_ID), &json!({"artist": "Band"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["error"].as_str().unwrap().contains("name"));
    assert_eq!(event_count(&db.conn).await, 0);
}

// ==================== Field rules through POST ====================

#[tokio::test]
async fn create_trims_text() {
    let db = TestDb::new().await;
    let (_, body) = send(
        &common::app(&db.conn),
        create_request(
            &organizer_bearer(ORGANIZER_ID),
            &json!({"name": "  Night Show  "}),
        ),
    )
    .await;
    assert_eq!(body["name"], "Night Show");
}

#[tokio::test]
async fn create_rejects_values_outside_their_limits() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let long = "x".repeat(201);
    let cases = [
        (json!({"name": "   "}), "name"),
        (json!({"name": "ok", "artist": long}), "artist"),
        (json!({"name": "ok", "tour": " "}), "tour"),
        (
            json!({"name": "ok", "description": "d".repeat(5001)}),
            "description",
        ),
        (
            json!({"name": "ok", "support_acts": vec!["act"; 21]}),
            "support_acts",
        ),
        (
            json!({"name": "ok", "support_acts": ["one", " "]}),
            "support_acts",
        ),
        (
            json!({"name": "ok", "poster_url": "http://cdn.example.com/p.jpg"}),
            "poster_url",
        ),
        (
            json!({"name": "ok", "poster_url": "cdn.example.com/p.jpg"}),
            "poster_url",
        ),
        (
            json!({"name": "ok", "event_starts_at": "2099-12-01T20:00:00"}),
            "event_starts_at",
        ),
        (
            json!({"name": "ok", "event_starts_at": "2099-12-01T20:00:00Z", "doors_open_at": "2099-12-01T21:00:00Z"}),
            "doors_open_at",
        ),
    ];
    for (request, field) in cases {
        let (status, body) = send(
            &app,
            create_request(&organizer_bearer(ORGANIZER_ID), &request),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert!(
            body["error"].as_str().unwrap().contains(field),
            "{field}: {body}"
        );
    }
    assert_eq!(event_count(&db.conn).await, 0);
}

#[tokio::test]
async fn create_rejects_server_owned_and_unknown_fields() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for extra in [
        json!({"status": "Scheduled"}),
        json!({"organizer_id": ORGANIZER_ID}),
        json!({"version": 3}),
        json!({"published_at": "2099-01-01T00:00:00Z"}),
        json!({"date": "2099-01-01T00:00:00Z"}),
    ] {
        let mut request = json!({"name": "Night Show"});
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (status, body) = send(
            &app,
            create_request(&organizer_bearer(ORGANIZER_ID), &request),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}");
        assert!(
            body["error"].as_str().unwrap().contains("unknown field"),
            "{body}"
        );
    }
    assert_eq!(event_count(&db.conn).await, 0);
}

// ==================== Partial edits ====================

#[tokio::test]
async fn omitted_fields_stay() {
    let db = TestDb::new().await;
    let mut event = draft(ORGANIZER_ID);
    event.tour = Some("World Tour".to_string());
    let event = insert(&db.conn, event).await;

    let (status, body) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"artist": "Band"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["artist"], "Band");
    assert_eq!(body["tour"], "World Tour");
    assert_eq!(body["name"], event.name);
}

#[tokio::test]
async fn null_clears_an_optional_field() {
    let db = TestDb::new().await;
    let mut event = draft(ORGANIZER_ID);
    event.tour = Some("World Tour".to_string());
    event.support_acts = vec!["Opener".to_string()];
    let event = insert(&db.conn, event).await;

    let (status, body) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"tour": null, "support_acts": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["tour"].is_null());
    assert_eq!(body["support_acts"], json!([]));
}

#[tokio::test]
async fn null_name_is_422() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let (status, _) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"name": null})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stored(&db.conn, event.id).await, event);
}

#[tokio::test]
async fn empty_patch_is_400() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let (status, body) = send(&common::app(&db.conn), patch(event.id, &json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string());
    assert_eq!(stored(&db.conn, event.id).await.version, 1);
}

#[tokio::test]
async fn patch_applies_field_limits_and_show_times() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let app = common::app(&db.conn);
    for (body, field) in [
        (json!({"name": "  "}), "name"),
        (
            json!({"poster_url": "ftp://cdn.example.com/p.jpg"}),
            "poster_url",
        ),
        (
            json!({"event_starts_at": "2099-12-01T20:00:00"}),
            "event_starts_at",
        ),
        (
            json!({"event_starts_at": "2099-12-01T20:00:00Z", "doors_open_at": "2099-12-01T21:00:00Z"}),
            "doors_open_at",
        ),
    ] {
        let (status, response) = send(&app, patch(event.id, &body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert!(
            response["error"].as_str().unwrap().contains(field),
            "{response}"
        );
    }
    assert_eq!(stored(&db.conn, event.id).await, event);
}

#[tokio::test]
async fn show_before_the_end_of_sales_is_422() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    let earlier = event.sale_ends_at.unwrap() - Duration::hours(1);
    let (status, _) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"event_starts_at": earlier.to_rfc3339()})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stored(&db.conn, event.id).await, event);
}

// ==================== Scheduled events stay schedulable ====================

#[tokio::test]
async fn clearing_the_artist_of_a_scheduled_event_is_422() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    let app = common::app(&db.conn);
    for body in [json!({"artist": null}), json!({"event_starts_at": null})] {
        let (status, _) = send(&app, patch(event.id, &body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert_eq!(stored(&db.conn, event.id).await, event);
}

// ==================== Server-owned and unknown fields ====================

#[tokio::test]
async fn patch_rejects_server_owned_and_unknown_fields() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let app = common::app(&db.conn);
    for body in [
        json!({"status": "Scheduled"}),
        json!({"organizer_id": Uuid::new_v4()}),
        json!({"version": 9}),
        json!({"id": Uuid::new_v4()}),
        json!({"created_at": "2099-01-01T00:00:00Z"}),
        json!({"date": "2099-01-01T00:00:00Z"}),
    ] {
        let (status, _) = send(&app, patch(event.id, &body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(stored(&db.conn, event.id).await, event);
}

// ==================== Sales window ====================

fn with_show_in_30_days(organizer_id: Uuid) -> event::Model {
    event::Model {
        event_starts_at: Some(now() + days(30)),
        ..draft(organizer_id)
    }
}

#[tokio::test]
async fn valid_window_is_saved() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, with_show_in_30_days(ORGANIZER_ID)).await;
    let (starts, ends) = (now() + days(1), now() + days(29));
    let (status, body) = send(
        &common::app(&db.conn),
        window(event.id, &window_body(starts, ends)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["sales_window"]["starts_at"],
        serde_json::to_value(starts).unwrap()
    );
    assert_eq!(
        body["sales_window"]["ends_at"],
        serde_json::to_value(ends).unwrap()
    );
    assert_eq!(body["version"], 2);
}

#[tokio::test]
async fn window_out_of_order_is_422() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, with_show_in_30_days(ORGANIZER_ID)).await;
    let app = common::app(&db.conn);
    let now = now();
    for (starts, ends) in [
        (now - Duration::hours(1), now + days(2)),
        (now + days(3), now + days(2)),
        (now + days(3), now + days(31)),
    ] {
        let (status, _) = send(&app, window(event.id, &window_body(starts, ends))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{starts} {ends}");
    }
    assert_eq!(stored(&db.conn, event.id).await, event);
}

#[tokio::test]
async fn window_without_a_show_start_is_422() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let (status, body) = send(
        &common::app(&db.conn),
        window(event.id, &window_body(now() + days(1), now() + days(2))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["error"].as_str().unwrap().contains("event_starts_at"));
}

#[tokio::test]
async fn window_missing_a_time_is_400() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, with_show_in_30_days(ORGANIZER_ID)).await;
    let (status, _) = send(
        &common::app(&db.conn),
        window(
            event.id,
            &json!({"starts_at": (now() + days(1)).to_rfc3339()}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ==================== Locked after sales open ====================

#[tokio::test]
async fn edits_after_sales_open_are_409() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, opened(ORGANIZER_ID)).await;
    let app = common::app(&db.conn);

    let (status, body) = send(
        &app,
        patch(event.id, &json!({"description": "Late change"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("locked"));

    let (status, _) = send(
        &app,
        window(event.id, &window_body(now() + days(1), now() + days(2))),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The lock wins over an invalid body.
    let (status, _) = send(&app, patch(event.id, &json!({"name": null}))).await;
    assert_eq!(status, StatusCode::CONFLICT);

    assert_eq!(stored(&db.conn, event.id).await, event);
}

#[tokio::test]
async fn edit_racing_the_opening_is_409_by_the_database_clock() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    db.conn
        .execute_unprepared(&format!(
            "UPDATE events SET sale_starts_at = now() + interval '1 second' WHERE id = '{}'",
            event.id
        ))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;

    let (status, _) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"description": "Too late"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stored(&db.conn, event.id).await.version, event.version);
}

#[tokio::test]
async fn draft_past_its_window_stays_editable() {
    let db = TestDb::new().await;
    let now = now();
    let event = insert(
        &db.conn,
        event::Model {
            event_starts_at: Some(now + days(10)),
            sale_starts_at: Some(now - days(2)),
            sale_ends_at: Some(now + days(5)),
            ..draft(ORGANIZER_ID)
        },
    )
    .await;
    assert_eq!(event.status, EventStatus::Draft);
    let (status, _) = send(
        &common::app(&db.conn),
        patch(event.id, &json!({"artist": "Band"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

// ==================== Versions ====================

#[tokio::test]
async fn each_change_increments_the_version_once() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let (_, created) = send(
        &app,
        create_request(&organizer_bearer(ORGANIZER_ID), &json!({"name": "Show"})),
    )
    .await;
    let id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    let (_, first) = send(&app, patch(id, &json!({"artist": "Band"}))).await;
    let (_, second) = send(&app, patch(id, &json!({"artist": "Band"}))).await;
    assert_eq!(created["version"], 1);
    assert_eq!(first["version"], 2);
    assert_eq!(second["version"], 3);

    let (status, _) = send(&app, patch(id, &json!({"name": null}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stored(&db.conn, id).await.version, 3);
}

// ==================== Unknown events ====================

#[tokio::test]
async fn patching_an_unknown_id_is_404() {
    let db = TestDb::new().await;
    let id = Uuid::new_v4();
    let (status, body) = send(
        &common::app(&db.conn),
        patch(id, &json!({"artist": "Band"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], format!("Event with ID {id} not found"));
}

// ==================== Scheduling ====================

fn schedule(id: Uuid) -> axum::http::Request<axum::body::Body> {
    json_request(
        "POST",
        &format!("/api/v1/events/{id}/schedule"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        &Value::Null,
    )
}

/// A draft that passes every scheduling check except zones, whose sales start in
/// 15 days (after the 10-day visibility lead time).
fn complete_draft(organizer_id: Uuid) -> event::Model {
    event::Model {
        status: EventStatus::Draft,
        version: 1,
        ..scheduled(organizer_id)
    }
}

async fn with_priced_zones(
    conn: &sea_orm::DatabaseConnection,
    event: event::Model,
) -> event::Model {
    let event = insert(conn, event).await;
    zone(conn, event.id, "z-pit", Some(65000), false).await;
    zone(conn, event.id, "z-upper", Some(30000), false).await;
    event
}

#[tokio::test]
async fn complete_draft_is_scheduled() {
    let db = TestDb::new().await;
    let event = with_priced_zones(&db.conn, complete_draft(ORGANIZER_ID)).await;
    let (status, body) = send(&common::app(&db.conn), schedule(event.id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "Scheduled");
    assert_eq!(body["version"], 2);
    assert_eq!(body["zones"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn each_failing_check_is_422_and_the_event_stays_a_draft() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let now = now();
    let cases: Vec<(event::Model, bool, &str)> = vec![
        (
            event::Model {
                artist: None,
                ..complete_draft(ORGANIZER_ID)
            },
            true,
            "artist is required to schedule",
        ),
        (
            event::Model {
                event_starts_at: None,
                ..complete_draft(ORGANIZER_ID)
            },
            true,
            "event_starts_at is required to schedule",
        ),
        (
            event::Model {
                venue_id: None,
                venue_map_version: None,
                ..complete_draft(ORGANIZER_ID)
            },
            true,
            "a venue is required to schedule",
        ),
        (
            complete_draft(ORGANIZER_ID),
            false,
            "the venue has no zones to price",
        ),
        (
            event::Model {
                sale_starts_at: None,
                sale_ends_at: None,
                ..complete_draft(ORGANIZER_ID)
            },
            true,
            "a sales window is required to schedule",
        ),
        (
            event::Model {
                sale_starts_at: Some(now - days(1)),
                ..complete_draft(ORGANIZER_ID)
            },
            true,
            "the sales window has already opened",
        ),
    ];
    for (event, priced, expected) in cases {
        let event = if priced {
            with_priced_zones(&db.conn, event).await
        } else {
            insert(&db.conn, event).await
        };
        let (status, body) = send(&app, schedule(event.id)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{expected}");
        assert_eq!(body["error"], expected);
        assert_eq!(stored(&db.conn, event.id).await, event, "{expected}");
    }

    // One unpriced zone among priced ones.
    let event = with_priced_zones(&db.conn, complete_draft(ORGANIZER_ID)).await;
    zone(&db.conn, event.id, "z-floor", None, false).await;
    let (status, body) = send(&app, schedule(event.id)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "every zone needs a price");
}

#[tokio::test]
async fn soft_deleted_zones_do_not_count() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, complete_draft(ORGANIZER_ID)).await;
    zone(&db.conn, event.id, "z-old", Some(1000), true).await;
    let (status, body) = send(&common::app(&db.conn), schedule(event.id)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "the venue has no zones to price");
}

#[tokio::test]
async fn scheduling_again_is_a_no_op() {
    let db = TestDb::new().await;
    let event = with_priced_zones(&db.conn, scheduled(ORGANIZER_ID)).await;
    let (status, body) = send(&common::app(&db.conn), schedule(event.id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], event.version);
    assert_eq!(stored(&db.conn, event.id).await, event);
}

#[tokio::test]
async fn scheduling_after_sales_opened_is_409() {
    let db = TestDb::new().await;
    let event = with_priced_zones(&db.conn, opened(ORGANIZER_ID)).await;
    let (status, _) = send(&common::app(&db.conn), schedule(event.id)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stored(&db.conn, event.id).await, event);
}
