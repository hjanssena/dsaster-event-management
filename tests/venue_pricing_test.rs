//! `PUT /api/v1/events/{id}/venue` through the real router, a real database and a
//! stub Venue Service serving recorded responses (`venue-pricing` spec, C2, ADR-001).

mod common;

use axum::http::StatusCode;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::model::event::{self, EventStatus};
use eventManagement_api::model::{event_pricing_tier, outbox};

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{days, draft, insert, now, published, scheduled, zone};
use common::venue_stub::{FIXTURE_ZONES, Scripted, VenueStub, map_with_zones};
use common::{json_request, send};

struct Setup {
    db: TestDb,
    stub: VenueStub,
    app: axum::Router,
}

async fn setup() -> Setup {
    let db = TestDb::new().await;
    let stub = VenueStub::start().await;
    let app = common::app_with_venue(&db.conn, &stub.url);
    Setup { db, stub, app }
}

fn put_venue(id: Uuid, body: &Value) -> axum::http::Request<axum::body::Body> {
    json_request(
        "PUT",
        &format!("/api/v1/events/{id}/venue"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        body,
    )
}

fn body(venue: Uuid, prices: &[(&str, i64)]) -> Value {
    json!({
        "venue_id": venue,
        "zones": prices.iter().map(|(id, price)| json!({"venue_zone_id": id, "price": price})).collect::<Vec<_>>()
    })
}

/// The event's zones as (id, name, price), in response order.
fn zones(event: &Value) -> Vec<(String, String, Option<i64>)> {
    event["zones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|z| {
            (
                z["venue_zone_id"].as_str().unwrap().to_string(),
                z["name"].as_str().unwrap().to_string(),
                z["price"].as_i64(),
            )
        })
        .collect()
}

fn zone_tuple(id: &str, name: &str, price: Option<i64>) -> (String, String, Option<i64>) {
    (id.to_string(), name.to_string(), price)
}

async fn rows(conn: &DatabaseConnection, event_id: Uuid) -> Vec<event_pricing_tier::Model> {
    event_pricing_tier::Entity::find()
        .filter(event_pricing_tier::Column::EventId.eq(event_id))
        .order_by_asc(event_pricing_tier::Column::CreatedAt)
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

/// A venue whose latest map is `version` with these zones.
fn venue_with(stub: &VenueStub, version: i32, zones: &[(&str, &str)]) -> Uuid {
    let venue = Uuid::new_v4();
    stub.add_venue(venue, version);
    stub.add_map(venue, version, map_with_zones(venue, version, zones));
    venue
}

/// Publishes a new map version of an existing venue.
fn new_version(stub: &VenueStub, venue: Uuid, version: i32, zones: &[(&str, &str)]) {
    stub.add_venue(venue, version);
    stub.add_map(venue, version, map_with_zones(venue, version, zones));
}

// --- Save the venue with its latest seat map --------------------------------------

#[tokio::test]
async fn first_venue_snapshots_the_map() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 2, &FIXTURE_ZONES);

    // One token, sent and then compared: a second token signed later can differ
    // in `iat`/`exp`.
    let token = organizer_bearer(ORGANIZER_ID);
    let (status, response) = send(
        &s.app,
        json_request(
            "PUT",
            &format!("/api/v1/events/{}/venue", event.id),
            Some(&token),
            None,
            &body(venue, &[("z-floor", 65000)]),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["venue_id"], venue.to_string());
    assert_eq!(response["venue_map_version"], 2);
    assert_eq!(response["version"], 2);
    assert_eq!(
        zones(&response),
        vec![
            zone_tuple("z-balcony", "Balcony", None),
            zone_tuple("z-box", "Box L", None),
            zone_tuple("z-floor", "Floor", Some(65000)),
        ]
    );
    // The organizer's own token reached Venue Service.
    let expected = token;
    assert!(
        s.stub
            .received()
            .iter()
            .all(|r| r.authorization.as_deref() == Some(expected.as_str()))
    );
}

#[tokio::test]
async fn saving_again_records_the_new_map_version() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 2, &FIXTURE_ZONES);
    send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-floor", 65000)])),
    )
    .await;
    new_version(&s.stub, venue, 3, &FIXTURE_ZONES);

    let (status, response) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["venue_map_version"], 3);
    assert!(zones(&response).contains(&zone_tuple("z-floor", "Floor", Some(65000))));
}

// --- Same venue keeps and updates prices -------------------------------------------

#[tokio::test]
async fn zone_left_out_keeps_its_price() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    send(
        &s.app,
        put_venue(
            event.id,
            &body(venue, &[("z-floor", 65000), ("z-balcony", 30000)]),
        ),
    )
    .await;

    let (_, response) = send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-balcony", 35000)])),
    )
    .await;
    let zones = zones(&response);
    assert!(zones.contains(&zone_tuple("z-floor", "Floor", Some(65000))));
    assert!(zones.contains(&zone_tuple("z-balcony", "Balcony", Some(35000))));
    assert_eq!(
        rows(&s.db.conn, event.id).await.len(),
        3,
        "updated in place"
    );
}

#[tokio::test]
async fn zone_removed_from_the_map_is_soft_deleted() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-box", 1000)])),
    )
    .await;
    new_version(
        &s.stub,
        venue,
        2,
        &[("z-floor", "Floor"), ("z-balcony", "Balcony")],
    );

    let (_, response) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert!(!zones(&response).iter().any(|(id, _, _)| id == "z-box"));
    let gone: Vec<_> = rows(&s.db.conn, event.id)
        .await
        .into_iter()
        .filter(|row| row.venue_zone_id == "z-box")
        .collect();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].deleted_at.is_some(), "soft-deleted, not removed");
}

#[tokio::test]
async fn zone_renamed_in_the_map_is_renamed() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-floor", 65000)])),
    )
    .await;
    new_version(
        &s.stub,
        venue,
        2,
        &[
            ("z-floor", "Pit"),
            ("z-balcony", "Balcony"),
            ("z-box", "Box L"),
        ],
    );

    let (_, response) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert!(zones(&response).contains(&zone_tuple("z-floor", "Pit", Some(65000))));
}

// --- New venue replaces the prices ----------------------------------------------------

#[tokio::test]
async fn new_venue_replaces_the_zones() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let first = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let second = venue_with(&s.stub, 4, &[("z-ga", "General")]);
    send(
        &s.app,
        put_venue(event.id, &body(first, &[("z-floor", 65000)])),
    )
    .await;

    let (status, response) = send(
        &s.app,
        put_venue(event.id, &body(second, &[("z-ga", 20000)])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["venue_id"], second.to_string());
    assert_eq!(response["venue_map_version"], 4);
    assert_eq!(
        zones(&response),
        vec![zone_tuple("z-ga", "General", Some(20000))]
    );
    let old: Vec<_> = rows(&s.db.conn, event.id)
        .await
        .into_iter()
        .filter(|row| row.venue_zone_id != "z-ga")
        .collect();
    assert_eq!(old.len(), 3);
    assert!(old.iter().all(|row| row.deleted_at.is_some()));
}

// --- Duplicate zones take the last entry ---------------------------------------------

#[tokio::test]
async fn zone_listed_twice_takes_the_last_price() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let (_, response) = send(
        &s.app,
        put_venue(
            event.id,
            &body(venue, &[("z-floor", 1000), ("z-floor", 2000)]),
        ),
    )
    .await;
    assert!(zones(&response).contains(&zone_tuple("z-floor", "Floor", Some(2000))));
}

// --- Rejected saves -----------------------------------------------------------------

#[tokio::test]
async fn price_not_greater_than_zero_is_422_without_calling_venue_service() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    for price in [0, -5] {
        let (status, response) = send(
            &s.app,
            put_venue(event.id, &body(venue, &[("z-floor", price)])),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{price}");
        assert!(response["error"].as_str().unwrap().contains("z-floor"));
    }
    assert!(s.stub.received().is_empty());
    assert_eq!(stored(&s.db.conn, event.id).await, event);
}

#[tokio::test]
async fn unknown_venue_is_422() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = Uuid::new_v4();
    let (status, response) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response["error"], format!("Venue {venue} does not exist"));
    assert_eq!(stored(&s.db.conn, event.id).await, event);
}

#[tokio::test]
async fn venue_without_a_seat_map_is_422() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = Uuid::new_v4();
    s.stub.add_venue(venue, 0);
    let (status, response) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(response["error"].as_str().unwrap().contains("no seat map"));
}

#[tokio::test]
async fn zone_not_in_the_map_is_422() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let (status, response) = send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-vip", 1000)])),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(response["error"].as_str().unwrap().contains("z-vip"));
    assert!(rows(&s.db.conn, event.id).await.is_empty());
}

#[tokio::test]
async fn scheduled_event_left_unpriced_is_422_and_unchanged() {
    let s = setup().await;
    let event = insert(&s.db.conn, scheduled(ORGANIZER_ID)).await;
    zone(&s.db.conn, event.id, "z-old", Some(1000), false).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);

    let (status, response) = send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-floor", 100)])),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response["error"], "every zone needs a price");
    assert_eq!(stored(&s.db.conn, event.id).await, event);
    let rows = rows(&s.db.conn, event.id).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].deleted_at.is_none());
}

#[tokio::test]
async fn zone_name_in_the_request_is_400() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let request = json!({"venue_id": venue, "zones": [{"venue_zone_id": "z-floor", "price": 100, "name": "VIP"}]});
    let (status, _) = send(&s.app, put_venue(event.id, &request)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// --- Venue saves follow the edit rules -----------------------------------------------

#[tokio::test]
async fn save_after_sales_opened_is_409_without_calling_venue_service() {
    let s = setup().await;
    let now = now();
    let event = insert(
        &s.db.conn,
        event::Model {
            sale_starts_at: Some(now - days(1)),
            sale_ends_at: Some(now + days(5)),
            event_starts_at: Some(now + days(10)),
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let (status, _) = send(&s.app, put_venue(event.id, &body(venue, &[]))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(s.stub.received().is_empty());
    assert_eq!(stored(&s.db.conn, event.id).await, event);
}

#[tokio::test]
async fn repricing_a_published_event_writes_event_updated() {
    let s = setup().await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let event = insert(
        &s.db.conn,
        event::Model {
            venue_id: Some(venue),
            venue_map_version: Some(1),
            ..published(ORGANIZER_ID, 30)
        },
    )
    .await;
    for (id, _) in FIXTURE_ZONES {
        zone(&s.db.conn, event.id, id, Some(1000), false).await;
    }

    let (status, response) = send(
        &s.app,
        put_venue(event.id, &body(venue, &[("z-floor", 99000)])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["version"], event.version + 1);

    let messages = outbox::Entity::find()
        .filter(outbox::Column::EventId.eq(event.id))
        .all(&s.db.conn)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].kind, "EventUpdated");
    let floor = messages[0].payload["event"]["zones"]
        .as_array()
        .unwrap()
        .iter()
        .find(|z| z["venue_zone_id"] == "z-floor")
        .cloned()
        .unwrap();
    assert_eq!(floor["price"], 99000);
}

#[tokio::test]
async fn pricing_every_zone_then_scheduling_succeeds() {
    let s = setup().await;
    let event = insert(
        &s.db.conn,
        event::Model {
            status: EventStatus::Draft,
            version: 1,
            venue_id: None,
            venue_map_version: None,
            ..scheduled(ORGANIZER_ID)
        },
    )
    .await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    let all: Vec<(&str, i64)> = FIXTURE_ZONES.iter().map(|(id, _)| (*id, 50000)).collect();
    let (status, _) = send(&s.app, put_venue(event.id, &body(venue, &all))).await;
    assert_eq!(status, StatusCode::OK);

    let (status, response) = send(
        &s.app,
        json_request(
            "POST",
            &format!("/api/v1/events/{}/schedule", event.id),
            Some(&organizer_bearer(ORGANIZER_ID)),
            None,
            &Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["status"], "Scheduled");
}

#[tokio::test]
async fn venue_service_down_is_503_with_retry_after() {
    let s = setup().await;
    let event = insert(&s.db.conn, draft(ORGANIZER_ID)).await;
    let venue = venue_with(&s.stub, 1, &FIXTURE_ZONES);
    s.stub.script(&[Scripted::status(503); 3]);

    let response =
        tower::ServiceExt::oneshot(s.app.clone(), put_venue(event.id, &body(venue, &[])))
            .await
            .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.headers().contains_key("retry-after"));
    assert_eq!(stored(&s.db.conn, event.id).await, event);
}
