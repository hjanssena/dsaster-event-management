//! `Idempotency-Key` on `POST /api/v1/events` (`idempotent-create` spec, ADR-008),
//! on a real database.

mod common;

use axum::http::StatusCode;
use sea_orm::ConnectionTrait;
use serde_json::json;
use uuid::Uuid;

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::{event_count, json_request, send};

fn create(key: Option<&str>, body: &serde_json::Value) -> axum::http::Request<axum::body::Body> {
    json_request(
        "POST",
        "/api/v1/events",
        Some(&organizer_bearer(ORGANIZER_ID)),
        key,
        body,
    )
}

#[tokio::test]
async fn missing_key_is_400() {
    let db = TestDb::new().await;
    let (status, body) = send(
        &common::app(&db.conn),
        create(None, &json!({"name": "Show"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("Idempotency-Key"));
    assert_eq!(event_count(&db.conn).await, 0);
}

#[tokio::test]
async fn malformed_key_is_400() {
    let db = TestDb::new().await;
    let (status, _) = send(
        &common::app(&db.conn),
        create(Some("abc"), &json!({"name": "Show"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(event_count(&db.conn).await, 0);
}

#[tokio::test]
async fn same_key_and_body_returns_the_first_response() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();
    let request = json!({"name": "Show", "artist": "Band"});

    let first = send(&app, create(Some(&key), &request)).await;
    let second = send(&app, create(Some(&key), &request)).await;
    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(second, first);
    assert_eq!(event_count(&db.conn).await, 1);
}

#[tokio::test]
async fn reformatted_request_is_the_same_request() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();

    let first = send(
        &app,
        create(Some(&key), &json!({"name": "Show", "artist": "Band"})),
    )
    .await;
    // Other key order, extra whitespace inside values that trimming removes.
    let request = json_request(
        "POST",
        "/api/v1/events",
        Some(&organizer_bearer(ORGANIZER_ID)),
        Some(&key),
        &serde_json::Value::Null,
    );
    let (parts, _) = request.into_parts();
    let reformatted = axum::http::Request::from_parts(
        parts,
        axum::body::Body::from("{\n  \"artist\" : \" Band \",\n  \"name\":\"Show\"\n}"),
    );
    let second = send(&app, reformatted).await;
    assert_eq!(second, first);
    assert_eq!(event_count(&db.conn).await, 1);
}

#[tokio::test]
async fn same_key_with_a_different_request_is_422() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();

    send(&app, create(Some(&key), &json!({"name": "Show"}))).await;
    let (status, body) = send(&app, create(Some(&key), &json!({"name": "Other"}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["error"].as_str().unwrap().contains("Idempotency-Key"));
    assert_eq!(event_count(&db.conn).await, 1);
}

#[tokio::test]
async fn keys_are_per_organizer() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();
    let body = json!({"name": "Show"});

    let (first_status, first) = send(&app, create(Some(&key), &body)).await;
    let (second_status, second) = send(
        &app,
        json_request(
            "POST",
            "/api/v1/events",
            Some(&organizer_bearer(Uuid::new_v4())),
            Some(&key),
            &body,
        ),
    )
    .await;
    assert_eq!(first_status, StatusCode::CREATED);
    assert_eq!(second_status, StatusCode::CREATED);
    assert_ne!(first["id"], second["id"]);
    assert_eq!(event_count(&db.conn).await, 2);
}

#[tokio::test]
async fn concurrent_repeats_create_one_event() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();
    let body = json!({"name": "Hot sale"});

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let app = app.clone();
        let request = create(Some(&key), &body);
        tasks.spawn(async move { send(&app, request).await });
    }
    let mut ids = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::CREATED);
        ids.push(body["id"].as_str().unwrap().to_string());
    }
    ids.dedup();
    assert_eq!(ids.len(), 1, "{ids:?}");
    assert_eq!(event_count(&db.conn).await, 1);
}

#[tokio::test]
async fn rejected_create_keeps_no_key() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();

    let (status, _) = send(&app, create(Some(&key), &json!({"name": "  "}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = send(&app, create(Some(&key), &json!({"name": "Fixed"}))).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn expired_key_is_unused() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let key = Uuid::new_v4().to_string();
    let body = json!({"name": "Show"});

    let (_, first) = send(&app, create(Some(&key), &body)).await;
    db.conn
        .execute_unprepared(&format!(
            "UPDATE idempotency_keys SET created_at = now() - interval '25 hours' WHERE key = '{key}'"
        ))
        .await
        .unwrap();
    let (status, second) = send(&app, create(Some(&key), &body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(second["id"], first["id"]);
    assert_eq!(event_count(&db.conn).await, 2);
}
