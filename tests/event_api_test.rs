//! Event read endpoints through the real router on a real database (ADR-011).

mod common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tower::ServiceExt;
use uuid::Uuid;

use common::auth::{ORGANIZER_ID, bearer, organizer_bearer, token_with_role, venue_owner_bearer};
use common::db::TestDb;
use common::fixtures::{draft, insert, published, scheduled, started, zone};

fn get_as(uri: &str, authorization: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header(header::AUTHORIZATION, authorization)
        .body(Body::empty())
        .unwrap()
}

/// The ids of a list response, in order.
fn ids(page: &serde_json::Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect()
}

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}

async fn json(response: Response) -> serde_json::Value {
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn assert_json_400(response: Response) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert!(json(response).await["error"].is_string());
}

// ==================== Documentation ====================

#[tokio::test]
async fn test_http_openapi_spec_is_public() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api-docs/openapi.json"))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let spec = json(response).await;
    assert!(spec["paths"]["/health"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events/{id}"]["get"].is_object());
    assert_eq!(
        spec["paths"]["/api/v1/events/mine"]["get"]["security"][0]["bearer_auth"],
        serde_json::json!([])
    );
    assert_eq!(
        spec["components"]["securitySchemes"]["bearer_auth"]["scheme"],
        "bearer"
    );
}

#[tokio::test]
async fn test_http_swagger_ui_and_assets_are_public() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for (path, expected_content) in [
        ("/swagger-ui/", "Swagger UI"),
        (
            "/swagger-ui/swagger-initializer.js",
            "/api-docs/openapi.json",
        ),
        ("/swagger-ui/swagger-ui.css", ".swagger-ui"),
        ("/swagger-ui/swagger-ui-bundle.js", "SwaggerUIBundle"),
    ] {
        let response = app.clone().oneshot(get(path)).await.unwrap();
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

// ==================== Swagger UI behind a path prefix (GH-48) ====================

async fn body_text(response: Response) -> String {
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn test_http_swagger_ui_loads_spec_without_base_path() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/swagger-ui/swagger-initializer.js"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let script = body_text(response).await;
    assert!(script.contains("\"/api-docs/openapi.json\""), "{script}");
}

#[tokio::test]
async fn test_http_swagger_ui_loads_spec_under_base_path() {
    let db = TestDb::new().await;
    let response = common::app_with_base_path(&db.conn, "/aura")
        .oneshot(get("/swagger-ui/swagger-initializer.js"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let script = body_text(response).await;
    assert!(
        script.contains("\"/aura/api-docs/openapi.json\""),
        "{script}"
    );
}

#[tokio::test]
async fn test_http_docs_are_public_with_base_path() {
    let db = TestDb::new().await;
    let app = common::app_with_base_path(&db.conn, "/aura");
    for (path, expected_content) in [
        ("/swagger-ui/", "Swagger UI"),
        ("/api-docs/openapi.json", "/api/v1/events"),
    ] {
        let response = app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(
            body_text(response).await.contains(expected_content),
            "{path}"
        );
    }
}

#[tokio::test]
async fn test_http_spec_has_no_servers_without_base_path() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api-docs/openapi.json"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let spec = json(response).await;
    assert!(spec.get("servers").is_none(), "{}", spec["servers"]);
}

#[tokio::test]
async fn test_http_spec_names_base_path_as_server() {
    let db = TestDb::new().await;
    let response = common::app_with_base_path(&db.conn, "/aura")
        .oneshot(get("/api-docs/openapi.json"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let spec = json(response).await;
    assert_eq!(spec["servers"], serde_json::json!([{ "url": "/aura" }]));
}

#[test]
fn test_generated_contract_has_no_servers() {
    use utoipa::OpenApi;
    assert!(
        eventManagement_api::openapi::ApiDoc::openapi()
            .servers
            .is_none()
    );
}

#[tokio::test]
async fn test_http_swagger_ui_redirect_without_base_path() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/swagger-ui"))
        .await
        .unwrap();
    assert!(response.status().is_redirection(), "{}", response.status());
    assert_eq!(response.headers()[header::LOCATION], "/swagger-ui/");
}

#[tokio::test]
async fn test_http_swagger_ui_redirect_keeps_base_path() {
    let db = TestDb::new().await;
    let response = common::app_with_base_path(&db.conn, "/aura")
        .oneshot(get("/swagger-ui"))
        .await
        .unwrap();
    assert!(response.status().is_redirection(), "{}", response.status());
    assert_eq!(response.headers()[header::LOCATION], "/aura/swagger-ui/");
}

// ==================== Malformed requests (ADR-010) ====================

#[tokio::test]
async fn test_http_get_event_by_id_400_bad_uuid() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api/v1/events/not-a-valid-uuid"))
        .await
        .unwrap();
    assert_json_400(response).await;
}

#[tokio::test]
async fn test_http_malformed_query_value_is_json_400() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api/v1/events?page=abc"))
        .await
        .unwrap();
    assert_json_400(response).await;
}

// ==================== Public list ====================

#[tokio::test]
async fn public_list_shows_only_upcoming_published_events_soonest_first() {
    let db = TestDb::new().await;
    insert(&db.conn, draft(ORGANIZER_ID)).await;
    insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    insert(&db.conn, started(ORGANIZER_ID)).await;
    let later = insert(&db.conn, published(ORGANIZER_ID, 40)).await;
    let sooner = insert(&db.conn, published(ORGANIZER_ID, 20)).await;

    let page = json(
        common::app(&db.conn)
            .oneshot(get("/api/v1/events"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        ids(&page),
        vec![sooner.id.to_string(), later.id.to_string()]
    );
    assert_eq!(page["total_items"], 2);
}

#[tokio::test]
async fn status_parameter_has_no_effect_on_the_public_list() {
    let db = TestDb::new().await;
    insert(&db.conn, draft(ORGANIZER_ID)).await;
    let shown = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let app = common::app(&db.conn);

    let plain = json(app.clone().oneshot(get("/api/v1/events")).await.unwrap()).await;
    let with_status = json(
        app.oneshot(get("/api/v1/events?status=Draft"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(with_status, plain);
    assert_eq!(ids(&with_status), vec![shown.id.to_string()]);
}

#[tokio::test]
async fn public_list_filters_by_venue() {
    let db = TestDb::new().await;
    let here = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    insert(&db.conn, published(ORGANIZER_ID, 21)).await;
    let venue = here.venue_id.unwrap();

    let page = json(
        common::app(&db.conn)
            .oneshot(get(&format!("/api/v1/events?venue_id={venue}")))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ids(&page), vec![here.id.to_string()]);
}

#[tokio::test]
async fn public_list_filters_by_organizer() {
    let db = TestDb::new().await;
    let other = Uuid::new_v4();
    insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let theirs = insert(&db.conn, published(other, 21)).await;
    insert(&db.conn, draft(other)).await;

    let page = json(
        common::app(&db.conn)
            .oneshot(get(&format!("/api/v1/events?organizer_id={other}")))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ids(&page), vec![theirs.id.to_string()]);
}

#[tokio::test]
async fn malformed_filter_is_json_400() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api/v1/events?venue_id=abc"))
        .await
        .unwrap();
    assert_json_400(response).await;
}

#[tokio::test]
async fn public_item_carries_the_lowest_active_price() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    zone(&db.conn, event.id, "z-pit", Some(65000), false).await;
    zone(&db.conn, event.id, "z-upper", Some(30000), false).await;
    zone(&db.conn, event.id, "z-old", Some(1000), true).await;

    let page = json(
        common::app(&db.conn)
            .oneshot(get("/api/v1/events"))
            .await
            .unwrap(),
    )
    .await;
    let item = &page["items"][0];
    assert_eq!(item["min_price"], 30000);
    assert_eq!(item["currency"], "USD");
    assert_eq!(item["name"], event.name);
    assert_eq!(item["artist"], "Headliner");
    assert_eq!(item["venue_id"], event.venue_id.unwrap().to_string());
    assert!(item["poster_url"].is_null());
    assert!(item["event_starts_at"].as_str().unwrap().ends_with('Z'));
    assert!(item["sales_window"]["starts_at"].is_string());
    assert!(item["sales_window"]["ends_at"].is_string());
}

#[tokio::test]
async fn list_page_runs_the_same_statements_for_1_or_15_events() {
    let db = TestDb::new().await;
    let statements = Arc::new(AtomicUsize::new(0));
    let mut counted = db.conn.clone();
    let counter = statements.clone();
    counted.set_metric_callback(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let app = common::app(&counted);

    let read = |app: axum::Router| async move {
        let response = app
            .oneshot(get("/api/v1/events?per_page=20"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        json(response).await
    };

    let first = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    zone(&db.conn, first.id, "z-pit", Some(1000), false).await;
    statements.store(0, Ordering::SeqCst);
    assert_eq!(read(app.clone()).await["total_items"], 1);
    let with_one = statements.load(Ordering::SeqCst);

    for day in 21..35 {
        let event = insert(&db.conn, published(ORGANIZER_ID, day)).await;
        zone(&db.conn, event.id, "z-pit", Some(1000), false).await;
    }
    statements.store(0, Ordering::SeqCst);
    assert_eq!(read(app).await["total_items"], 15);
    let with_fifteen = statements.load(Ordering::SeqCst);

    assert!(with_one > 0);
    assert_eq!(with_one, with_fifteen);
}

#[tokio::test]
async fn second_page_has_the_paginated_envelope() {
    let db = TestDb::new().await;
    for day in [20, 21, 22] {
        insert(&db.conn, published(ORGANIZER_ID, day)).await;
    }
    let page = json(
        common::app(&db.conn)
            .oneshot(get("/api/v1/events?page=2&per_page=2"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["page"], 2);
    assert_eq!(page["per_page"], 2);
    assert_eq!(page["total_items"], 3);
    assert_eq!(page["total_pages"], 2);
}

#[tokio::test]
async fn get_events_alias_route_serves_the_list() {
    let db = TestDb::new().await;
    insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let page = json(common::app(&db.conn).oneshot(get("/events")).await.unwrap()).await;
    assert_eq!(page["total_items"], 1);
}

// ==================== One event ====================

#[tokio::test]
async fn published_event_is_readable_without_a_token() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let response = common::app(&db.conn)
        .oneshot(get(&format!("/api/v1/events/{}", event.id)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["id"], event.id.to_string());
}

#[tokio::test]
async fn published_event_stays_readable_after_the_show_starts() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, started(ORGANIZER_ID)).await;
    let response = common::app(&db.conn)
        .oneshot(get(&format!("/api/v1/events/{}", event.id)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn owner_reads_its_draft() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let response = common::app(&db.conn)
        .oneshot(get_as(
            &format!("/api/v1/events/{}", event.id),
            &organizer_bearer(ORGANIZER_ID),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["status"], "Draft");
}

#[tokio::test]
async fn others_get_404_on_an_unpublished_event() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for event in [draft(ORGANIZER_ID), scheduled(ORGANIZER_ID)] {
        let event = insert(&db.conn, event).await;
        let uri = format!("/api/v1/events/{}", event.id);
        let not_found = format!("Event with ID {} not found", event.id);

        let anonymous = app.clone().oneshot(get(&uri)).await.unwrap();
        assert_eq!(anonymous.status(), StatusCode::NOT_FOUND);
        assert_eq!(json(anonymous).await["error"], not_found);

        for authorization in [
            bearer("not-a-jwt"),
            organizer_bearer(Uuid::new_v4()),
            // The owner's subject, but not an organizer token.
            bearer(&token_with_role(ORGANIZER_ID, "VENUE_OWNER")),
            venue_owner_bearer(),
        ] {
            let response = app
                .clone()
                .oneshot(get_as(&uri, &authorization))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{authorization}");
            assert_eq!(json(response).await["error"], not_found, "{authorization}");
        }
    }
}

#[tokio::test]
async fn unknown_id_is_404() {
    let db = TestDb::new().await;
    let id = Uuid::new_v4();
    let response = common::app(&db.conn)
        .oneshot(get_as(
            &format!("/api/v1/events/{id}"),
            &organizer_bearer(ORGANIZER_ID),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        json(response).await["error"],
        format!("Event with ID {id} not found")
    );
}

#[tokio::test]
async fn published_event_object_has_every_contract_field() {
    let db = TestDb::new().await;
    let mut event = published(ORGANIZER_ID, 20);
    event.tour = Some("World Tour".to_string());
    event.support_acts = vec!["Opener One".to_string(), "Opener Two".to_string()];
    event.description = Some("One night only.".to_string());
    event.poster_url = Some("https://cdn.example.com/poster.jpg".to_string());
    event.doors_open_at = event
        .event_starts_at
        .map(|t| t - chrono::Duration::hours(2));
    let event = insert(&db.conn, event).await;
    zone(&db.conn, event.id, "z-upper", Some(30000), false).await;
    zone(&db.conn, event.id, "z-pit", Some(65000), false).await;

    let body = json(
        common::app(&db.conn)
            .oneshot(get(&format!("/api/v1/events/{}", event.id)))
            .await
            .unwrap(),
    )
    .await;

    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "artist",
            "created_at",
            "currency",
            "description",
            "doors_open_at",
            "event_starts_at",
            "id",
            "name",
            "organizer_id",
            "poster_url",
            "published_at",
            "sales_window",
            "status",
            "support_acts",
            "tour",
            "updated_at",
            "venue_id",
            "venue_map_version",
            "version",
            "zones",
        ]
    );
    assert_eq!(body["version"], 3);
    assert_eq!(body["status"], "Scheduled");
    assert_eq!(body["organizer_id"], ORGANIZER_ID.to_string());
    assert_eq!(
        body["support_acts"],
        serde_json::json!(["Opener One", "Opener Two"])
    );
    assert_eq!(body["venue_map_version"], 1);
    assert_eq!(body["currency"], "USD");
    assert_eq!(
        body["zones"],
        serde_json::json!([
            {"venue_zone_id": "z-pit", "name": "Zone z-pit", "price": 65000},
            {"venue_zone_id": "z-upper", "name": "Zone z-upper", "price": 30000},
        ])
    );
    let starts = event.sale_starts_at.unwrap();
    assert_eq!(
        body["sales_window"]["starts_at"],
        serde_json::to_value(starts).unwrap()
    );
    for field in [
        "event_starts_at",
        "doors_open_at",
        "published_at",
        "created_at",
        "updated_at",
    ] {
        assert!(body[field].as_str().unwrap().ends_with('Z'), "{field}");
    }
}

#[tokio::test]
async fn draft_object_has_nulls_and_empty_arrays() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, draft(ORGANIZER_ID)).await;
    let body = json(
        common::app(&db.conn)
            .oneshot(get_as(
                &format!("/api/v1/events/{}", event.id),
                &organizer_bearer(ORGANIZER_ID),
            ))
            .await
            .unwrap(),
    )
    .await;
    for field in [
        "artist",
        "venue_id",
        "venue_map_version",
        "event_starts_at",
        "sales_window",
        "published_at",
    ] {
        assert!(body[field].is_null(), "{field}");
    }
    assert_eq!(body["support_acts"], serde_json::json!([]));
    assert_eq!(body["zones"], serde_json::json!([]));
    assert_eq!(body["status"], "Draft");
    assert_eq!(body["version"], 1);
}

#[tokio::test]
async fn soft_deleted_zones_are_hidden() {
    let db = TestDb::new().await;
    let event = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    zone(&db.conn, event.id, "z-pit", Some(65000), false).await;
    zone(&db.conn, event.id, "z-gone", Some(1000), true).await;
    let body = json(
        common::app(&db.conn)
            .oneshot(get(&format!("/api/v1/events/{}", event.id)))
            .await
            .unwrap(),
    )
    .await;
    let zone_ids: Vec<&str> = body["zones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|zone| zone["venue_zone_id"].as_str().unwrap())
        .collect();
    assert_eq!(zone_ids, vec!["z-pit"]);
}

// ==================== Organizer's own list ====================

#[tokio::test]
async fn mine_lists_own_events_in_any_state_most_recently_updated_first() {
    let db = TestDb::new().await;
    let now = common::fixtures::now();
    let mut oldest = draft(ORGANIZER_ID);
    oldest.updated_at = now - chrono::Duration::hours(3);
    let mut middle = scheduled(ORGANIZER_ID);
    middle.updated_at = now - chrono::Duration::hours(2);
    let mut newest = published(ORGANIZER_ID, 20);
    newest.updated_at = now - chrono::Duration::hours(1);
    let oldest = insert(&db.conn, oldest).await;
    let middle = insert(&db.conn, middle).await;
    let newest = insert(&db.conn, newest).await;
    insert(&db.conn, draft(Uuid::new_v4())).await;
    insert(&db.conn, published(Uuid::new_v4(), 21)).await;

    let page = json(
        common::app(&db.conn)
            .oneshot(get_as(
                "/api/v1/events/mine",
                &organizer_bearer(ORGANIZER_ID),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        ids(&page),
        vec![
            newest.id.to_string(),
            middle.id.to_string(),
            oldest.id.to_string()
        ]
    );
    assert_eq!(page["total_items"], 3);

    let mut keys: Vec<&str> = page["items"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "artist",
            "event_starts_at",
            "id",
            "name",
            "poster_url",
            "published_at",
            "sales_window",
            "status",
            "updated_at",
            "venue_id",
            "version",
        ]
    );
    assert!(page["items"][2]["sales_window"].is_null());
    assert!(page["items"][1]["published_at"].is_null());
}

#[tokio::test]
async fn mine_filters_by_status() {
    let db = TestDb::new().await;
    let only_draft = insert(&db.conn, draft(ORGANIZER_ID)).await;
    insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    insert(&db.conn, published(ORGANIZER_ID, 20)).await;

    let page = json(
        common::app(&db.conn)
            .oneshot(get_as(
                "/api/v1/events/mine?status=Draft",
                &organizer_bearer(ORGANIZER_ID),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ids(&page), vec![only_draft.id.to_string()]);
}

#[tokio::test]
async fn mine_with_an_unknown_status_is_json_400() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get_as(
            "/api/v1/events/mine?status=Published",
            &organizer_bearer(ORGANIZER_ID),
        ))
        .await
        .unwrap();
    assert_json_400(response).await;
}
