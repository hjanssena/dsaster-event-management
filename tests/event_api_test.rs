mod common;

use std::collections::HashSet;
use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use chrono::{Duration, Utc};
use sea_orm::DatabaseConnection;
use tower::ServiceExt;
use uuid::Uuid;

use eventManagement_api::{
    AppState, api,
    config::{HttpConfig, PaginationConfig},
    model::dtos::{
        EventConfirmationDto, EventResponseDto, PaginatedOrganizerEventsResponse,
        PaginatedPublicEventsResponse,
    },
    repository::SeaOrmEventRepository,
    service::{EventService, MockVenueClient, VenueClient},
};

use common::auth::{ORGANIZER_ID, expired_token, organizer_bearer, venue_owner_bearer};
use common::db::TestDb;
use common::fixtures::EventSeed;

fn create_test_app(db: DatabaseConnection, venue_client: Arc<dyn VenueClient>) -> Router {
    let repo = Arc::new(SeaOrmEventRepository::new(db.clone()));
    let service = Arc::new(EventService::new(
        repo,
        venue_client,
        PaginationConfig {
            default_page_size: 10,
            max_page_size: 100,
        },
    ));
    let state = AppState {
        db,
        event_service: service,
        token_verifier: common::auth::verifier(),
        ticket_db: None,
        search_db: None,
    };

    api::build_router(
        state,
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
        },
    )
}

fn disconnected_app() -> Router {
    create_test_app(
        DatabaseConnection::Disconnected,
        Arc::new(MockVenueClient::new_permissive()),
    )
}

fn bearer(organizer_id: Uuid) -> String {
    organizer_bearer(organizer_id)
}

fn post_event_request(payload: &serde_json::Value, authorization: Option<String>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/events")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder
        .body(Body::from(serde_json::to_vec(payload).unwrap()))
        .unwrap()
}

fn patch_event_request(uri: &str, body: Body, authorization: Option<String>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("PATCH")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(body).unwrap()
}

fn valid_event_payload() -> serde_json::Value {
    serde_json::json!({
        "name": "Evento Autenticado",
        "artist": "Artista",
        "date": (Utc::now() + Duration::days(30)).to_rfc3339(),
        "venueId": Uuid::new_v4().to_string()
    })
}

async fn error_message(response: axum::response::Response) -> String {
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    json["error"].as_str().unwrap().to_string()
}

async fn assert_json_400(response: axum::response::Response) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    assert!(!error_message(response).await.is_empty());
}

// ==================== OpenAPI & Swagger ====================

#[tokio::test]
async fn test_http_openapi_spec_is_public() {
    let response = disconnected_app()
        .oneshot(
            Request::builder()
                .uri("/api-docs/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let spec: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(spec["paths"]["/health"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events/mine"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events/{id}"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events/{id}"]["patch"].is_object());
    assert_eq!(
        spec["paths"]["/api/v1/events/mine"]["get"]["security"][0]["bearer_auth"],
        serde_json::json!([])
    );
    let public_params = spec["paths"]["/api/v1/events"]["get"]["parameters"]
        .as_array()
        .unwrap();
    assert!(
        !public_params.iter().any(|param| param["name"] == "status"),
        "public GET /api/v1/events must not expose a status query parameter"
    );
    assert_eq!(
        spec["paths"]["/api/v1/events"]["post"]["security"][0]["bearer_auth"],
        serde_json::json!([])
    );
    assert_eq!(
        spec["components"]["securitySchemes"]["bearer_auth"]["scheme"],
        "bearer"
    );
}

#[tokio::test]
async fn test_http_swagger_ui_and_assets_are_public() {
    let app = disconnected_app();
    for (path, expected_content) in [
        ("/swagger-ui/", "Swagger UI"),
        (
            "/swagger-ui/swagger-initializer.js",
            "/api-docs/openapi.json",
        ),
        ("/swagger-ui/swagger-ui.css", ".swagger-ui"),
        ("/swagger-ui/swagger-ui-bundle.js", "SwaggerUIBundle"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(
            String::from_utf8(body.to_vec())
                .unwrap()
                .contains(expected_content),
            "{path}"
        );
    }
}

// ==================== GET Endpoints ====================

#[tokio::test]
async fn test_http_get_event_by_id_200_ok_contract_shape() {
    let db = TestDb::new().await;
    let venue_id = Uuid::new_v4();
    let event_id = EventSeed::published(
        ORGANIZER_ID,
        venue_id,
        "Festival Primavera",
        Utc::now() + Duration::days(30),
    )
    .with_artist(Some("Fuerza Regida"))
    .with_tour(Some("Spring Tour"))
    .with_support_acts(&["Grupo Frontera"])
    .with_poster_url(Some("https://cdn.example.com/posters/spring.jpg"))
    .clear_zones()
    .with_zone("z-pit", "Pit", Some(65_000))
    .with_zone("z-upper", "Upper Tier", Some(30_000))
    .with_deleted_zone("z-deleted", "Removed", Some(10_000))
    .insert(&db.conn)
    .await;

    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/events/{event_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(raw["currency"], "USD");
    assert_eq!(raw["zones"][0]["venue_zone_id"], "z-pit");
    assert_eq!(raw["zones"][0]["price"], serde_json::json!(65000));
    assert!(raw["zones"][0]["price"].is_i64());
    assert!(raw["event_starts_at"].as_str().unwrap().ends_with('Z'));
    assert!(raw["published_at"].as_str().unwrap().ends_with('Z'));
    assert!(
        raw["sales_window"]["starts_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    let event: EventResponseDto = serde_json::from_value(raw).unwrap();
    assert_eq!(event.id, event_id);
    assert_eq!(event.name, "Festival Primavera");
    assert_eq!(event.zones.len(), 2);
}

#[tokio::test]
async fn test_http_get_event_by_id_404_not_found() {
    let db = TestDb::new().await;
    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));
    let non_existent = Uuid::new_v4();

    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/events/{non_existent}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        error_message(response)
            .await
            .contains(&non_existent.to_string())
    );
}

#[tokio::test]
async fn test_http_get_event_by_id_400_bad_uuid() {
    let response = disconnected_app()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events/not-a-valid-uuid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_json_400(response).await;
}

#[tokio::test]
async fn test_http_get_events_paginated_and_alias_route() {
    let db = TestDb::new().await;
    for i in 1..=5 {
        EventSeed::published(
            ORGANIZER_ID,
            Uuid::new_v4(),
            &format!("Show {i}"),
            Utc::now() + Duration::days(i),
        )
        .insert(&db.conn)
        .await;
    }

    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events?page=1&per_page=2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let paginated: PaginatedPublicEventsResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(paginated.page, 1);
    assert_eq!(paginated.per_page, 2);
    assert_eq!(paginated.total_items, 5);
    assert_eq!(paginated.total_pages, 3);
    assert_eq!(paginated.items.len(), 2);
    assert_eq!(paginated.items[0].name, "Show 1");
    assert_eq!(paginated.items[1].name, "Show 2");

    let alias = app
        .oneshot(
            Request::builder()
                .uri("/events?page=1&per_page=10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alias.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_http_get_events_excludes_non_public_and_past_and_ignores_status_filter() {
    let db = TestDb::new().await;
    let venue_id = Uuid::new_v4();

    EventSeed::draft(ORGANIZER_ID, "Draft Show")
        .insert(&db.conn)
        .await;
    EventSeed::scheduled_unpublished(
        ORGANIZER_ID,
        venue_id,
        "Unpublished Scheduled",
        Utc::now() + Duration::days(3),
    )
    .insert(&db.conn)
    .await;
    let past_id = EventSeed::published(
        ORGANIZER_ID,
        venue_id,
        "Past Published",
        Utc::now() - Duration::hours(1),
    )
    .insert(&db.conn)
    .await;
    let upcoming_id = EventSeed::published(
        ORGANIZER_ID,
        venue_id,
        "Upcoming Published",
        Utc::now() + Duration::days(5),
    )
    .clear_zones()
    .with_zone("z-pit", "Pit", Some(65_000))
    .with_zone("z-upper", "Upper", Some(30_000))
    .with_deleted_zone("z-old", "Old", Some(5_000))
    .insert(&db.conn)
    .await;

    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events?status=Draft")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(raw["total_items"], 1);
    assert_eq!(raw["items"][0]["id"], upcoming_id.to_string());
    assert_eq!(raw["items"][0]["min_price"], 30000);
    assert_eq!(raw["items"][0]["currency"], "USD");
    assert!(
        raw["items"][0]["event_starts_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    // Past published event leaves the list, but remains readable by ID.
    let past_detail = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/events/{past_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(past_detail.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_http_get_my_events_filtering_ordering_and_alias_exclusion() {
    let db = TestDb::new().await;
    let other_organizer = Uuid::new_v4();
    let venue_id = Uuid::new_v4();
    let base = Utc::now() - Duration::hours(12);

    let draft_id = EventSeed::draft(ORGANIZER_ID, "My Draft")
        .with_timestamps(base, base + Duration::hours(4))
        .insert(&db.conn)
        .await;
    let scheduled_id = EventSeed::scheduled_unpublished(
        ORGANIZER_ID,
        venue_id,
        "My Scheduled",
        Utc::now() + Duration::days(10),
    )
    .with_timestamps(base, base + Duration::hours(2))
    .insert(&db.conn)
    .await;
    EventSeed::published(
        other_organizer,
        venue_id,
        "Other Organizer Event",
        Utc::now() + Duration::days(10),
    )
    .with_timestamps(base, base + Duration::hours(8))
    .insert(&db.conn)
    .await;

    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));

    // Querying with another organizer_id parameter still returns only the caller's events.
    let all_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/events/mine?organizer_id={other_organizer}"
                ))
                .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(all_res.status(), StatusCode::OK);
    let all_body = to_bytes(all_res.into_body(), usize::MAX).await.unwrap();
    let all_raw: serde_json::Value = serde_json::from_slice(&all_body).unwrap();
    assert!(all_raw["items"][0]["artist"].is_null());
    assert!(all_raw["items"][0]["sales_window"].is_null());
    assert!(all_raw["items"][0]["published_at"].is_null());
    assert!(
        all_raw["items"][0]["updated_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    let all: PaginatedOrganizerEventsResponse = serde_json::from_value(all_raw).unwrap();
    assert_eq!(all.total_items, 2);
    assert_eq!(all.items[0].id, draft_id);
    assert_eq!(all.items[1].id, scheduled_id);

    let filtered = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events/mine?status=Scheduled")
                .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(filtered.status(), StatusCode::OK);
    let filtered_body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
    let filtered_page: PaginatedOrganizerEventsResponse =
        serde_json::from_slice(&filtered_body).unwrap();
    assert_eq!(filtered_page.total_items, 1);
    assert_eq!(filtered_page.items[0].id, scheduled_id);

    for bad_status in ["Published", "draft", "Cancelled", ""] {
        let bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/events/mine?status={bad_status}"))
                    .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_json_400(bad).await;
    }

    // Legacy `/events` compatibility alias does not expose `/mine`.
    let alias_mine = app
        .oneshot(
            Request::builder()
                .uri("/events/mine")
                .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_json_400(alias_mine).await;
}

// ==================== Transitional POST & PATCH ====================

#[tokio::test]
async fn test_http_post_event_201_created_and_alias() {
    let db = TestDb::new().await;
    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));
    let venue_id = Uuid::new_v4();
    let payload = serde_json::json!({
        "name": "Muse World Tour 2026",
        "artist": "Muse",
        "date": (Utc::now() + Duration::days(45)).to_rfc3339(),
        "venueId": venue_id.to_string(),
        "description": "Stadium show"
    });

    let response = app
        .clone()
        .oneshot(post_event_request(&payload, Some(bearer(ORGANIZER_ID))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let confirmation: EventConfirmationDto = serde_json::from_slice(&body).unwrap();
    assert_eq!(confirmation.name, "Muse World Tour 2026");
    assert_eq!(confirmation.venue_id, venue_id);
    assert_eq!(confirmation.status, "Draft");

    let alias = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/events")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                .body(Body::from(serde_json::to_vec(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alias.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_http_post_event_venue_not_found_422() {
    let db = TestDb::new().await;
    let allowed = HashSet::from([Uuid::new_v4()]);
    let app = create_test_app(
        db.conn.clone(),
        Arc::new(MockVenueClient::new_with_venues(allowed)),
    );

    let response = app
        .oneshot(post_event_request(
            &valid_event_payload(),
            Some(bearer(ORGANIZER_ID)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn test_http_patch_event_200_ok_and_persists_state() {
    let db = TestDb::new().await;
    let old_venue = Uuid::new_v4();
    let new_venue = Uuid::new_v4();
    let event_id = EventSeed::draft(ORGANIZER_ID, "Original Concert")
        .with_artist(Some("Original Band"))
        .with_venue(old_venue, 1)
        .with_event_starts_at(Utc::now() + Duration::days(20))
        .insert(&db.conn)
        .await;

    let app = create_test_app(
        db.conn.clone(),
        Arc::new(MockVenueClient::new_with_venues(HashSet::from([new_venue]))),
    );
    let next_date = Utc::now() + Duration::days(60);
    let payload = serde_json::json!({
        "name": "  Updated Concert  ",
        "artist": "Updated Band",
        "date": next_date.to_rfc3339(),
        "venueId": new_venue.to_string(),
    });

    let response = app
        .clone()
        .oneshot(patch_event_request(
            &format!("/api/v1/events/{event_id}"),
            Body::from(serde_json::to_vec(&payload).unwrap()),
            Some(bearer(ORGANIZER_ID)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let updated: EventResponseDto = serde_json::from_slice(&body).unwrap();
    assert_eq!(updated.name, "Updated Concert");
    assert_eq!(updated.venue_id, Some(new_venue));
    assert_eq!(updated.version, 2);

    let detail = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/events/{event_id}"))
                .header(header::AUTHORIZATION, bearer(ORGANIZER_ID))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail.status(), StatusCode::OK);
    let detail_body = to_bytes(detail.into_body(), usize::MAX).await.unwrap();
    let persisted: EventResponseDto = serde_json::from_slice(&detail_body).unwrap();
    assert_eq!(persisted.name, "Updated Concert");
    assert_eq!(persisted.venue_id, Some(new_venue));
}

#[tokio::test]
async fn test_http_patch_event_auth_401_403_404_and_server_owned_fields_400() {
    let db = TestDb::new().await;
    let event_id = EventSeed::draft(ORGANIZER_ID, "Owned")
        .insert(&db.conn)
        .await;
    let foreign_id = EventSeed::draft(Uuid::new_v4(), "Foreign")
        .insert(&db.conn)
        .await;
    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));

    for auth in [
        None,
        Some("Basic dXNlcjpwYXNz".to_string()),
        Some("Bearer invalid-token".to_string()),
        Some(format!("Bearer {}", expired_token(ORGANIZER_ID))),
    ] {
        let res = app
            .clone()
            .oneshot(patch_event_request(
                &format!("/api/v1/events/{event_id}"),
                Body::from(r#"{"name":"Changed"}"#),
                auth,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let forbidden = app
        .clone()
        .oneshot(patch_event_request(
            &format!("/api/v1/events/{event_id}"),
            Body::from(r#"{"name":"Changed"}"#),
            Some(venue_owner_bearer()),
        ))
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let foreign = app
        .clone()
        .oneshot(patch_event_request(
            &format!("/api/v1/events/{foreign_id}"),
            Body::from(r#"{"name":"Changed"}"#),
            Some(bearer(ORGANIZER_ID)),
        ))
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    for payload in [
        serde_json::json!({ "id": Uuid::new_v4() }),
        serde_json::json!({ "organizer_id": Uuid::new_v4() }),
        serde_json::json!({ "status": "Scheduled" }),
        serde_json::json!({ "version": 99 }),
        serde_json::json!({ "published_at": Utc::now().to_rfc3339() }),
        serde_json::json!({ "unexpected": "nope" }),
        serde_json::json!({}),
    ] {
        let res = app
            .clone()
            .oneshot(patch_event_request(
                &format!("/api/v1/events/{event_id}"),
                Body::from(serde_json::to_vec(&payload).unwrap()),
                Some(bearer(ORGANIZER_ID)),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{payload}");
    }
}

// ==================== Unparseable requests (ADR-010) ====================

fn organizer_post(body: &str, content_type: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/events")
        .header(header::AUTHORIZATION, bearer(ORGANIZER_ID));
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn test_http_unparseable_requests_are_json_400_and_no_offset_is_422() {
    let db = TestDb::new().await;
    let event_id = EventSeed::draft(ORGANIZER_ID, "Show")
        .insert(&db.conn)
        .await;
    let app = create_test_app(db.conn.clone(), Arc::new(MockVenueClient::new_permissive()));

    assert_json_400(
        app.clone()
            .oneshot(organizer_post("{not json", Some("application/json")))
            .await
            .unwrap(),
    )
    .await;

    assert_json_400(
        app.clone()
            .oneshot(organizer_post(&valid_event_payload().to_string(), None))
            .await
            .unwrap(),
    )
    .await;

    assert_json_400(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/events?page=abc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;

    assert_json_400(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/events?venue_id=not-a-uuid")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;

    let mut no_offset = valid_event_payload();
    no_offset["date"] = serde_json::json!("2099-12-01T10:00:00");
    let post_422 = app
        .clone()
        .oneshot(organizer_post(
            &no_offset.to_string(),
            Some("application/json"),
        ))
        .await
        .unwrap();
    assert_eq!(post_422.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(error_message(post_422).await.contains("timezone offset"));

    let patch_422 = app
        .oneshot(patch_event_request(
            &format!("/api/v1/events/{event_id}"),
            Body::from(r#"{"date":"2099-12-01T10:00:00"}"#),
            Some(bearer(ORGANIZER_ID)),
        ))
        .await
        .unwrap();
    assert_eq!(patch_422.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(error_message(patch_422).await.contains("timezone offset"));
}
