//! Event authoring through the real router on a real database (`event-authoring`
//! spec, C1, C3, C4, C5). Venues and zones come from fixtures until zones can be
//! saved through the API.

mod common;

use axum::http::StatusCode;
use serde_json::json;

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::{create_request, event_count, send};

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
