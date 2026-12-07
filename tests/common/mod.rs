//! Shared test helpers. Each test binary uses only part of them.
#![allow(dead_code)]

pub mod auth;
pub mod db;
pub mod fixtures;
pub mod kafka;
pub mod logs;
pub mod otlp_stub;
pub mod trace;
pub mod venue_stub;

use std::sync::Arc;

use axum::Router;
use eventManagement_api::{
    AppState, api,
    config::{HttpConfig, PaginationConfig},
    migration::{Migrator, MigratorTrait},
    repository::SeaOrmEventRepository,
    service::EventService,
};
use sea_orm::{DatabaseConnection, DbErr};

/// Ejecuta las migraciones de SeaORM sobre la base de datos indicada para pruebas de integración
pub async fn run_migrations(db: &DatabaseConnection) -> Result<(), DbErr> {
    Migrator::up(db, None).await
}

/// Page sizes of the test router: the documented defaults (ADR-006).
pub const PAGINATION: PaginationConfig = PaginationConfig {
    default_page_size: 10,
    max_page_size: 100,
};

/// `EVENT_VISIBILITY_LEAD_DAYS` of the test router: the documented default.
pub const VISIBILITY_LEAD_DAYS: u32 = 10;

/// `IDEMPOTENCY_KEY_TTL_HOURS` of the test router: the documented default, 24 hours.
pub const IDEMPOTENCY_KEY_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// A Venue Service address nothing listens on, for tests that never save a venue.
pub const NO_VENUE_SERVICE: &str = "http://127.0.0.1:9";

/// The real Venue Service client on `venue_url`, with fast retries.
pub fn venue_client(venue_url: &str) -> Arc<dyn eventManagement_api::service::VenueClient> {
    Arc::new(eventManagement_api::service::HttpVenueClient::new(
        venue_url.to_string(),
        std::time::Duration::from_secs(2),
        eventManagement_api::service::resilience::Resilience::new(
            "venue-service",
            venue_stub::test_retry(),
            venue_stub::test_breaker(),
        ),
    ))
}

/// The service's state on a test database, with the real repository and verifier.
pub fn state_with(conn: DatabaseConnection, pagination: PaginationConfig) -> AppState {
    state_with_venue(conn, pagination, NO_VENUE_SERVICE)
}

/// Like `state_with`, reading venues from `venue_url` (a `VenueStub`).
pub fn state_with_venue(
    conn: DatabaseConnection,
    pagination: PaginationConfig,
    venue_url: &str,
) -> AppState {
    let repo = Arc::new(SeaOrmEventRepository::new(conn.clone()));
    AppState {
        db: conn,
        event_service: Arc::new(EventService::new(
            repo,
            pagination,
            VISIBILITY_LEAD_DAYS,
            IDEMPOTENCY_KEY_TTL,
            venue_client(venue_url),
        )),
        token_verifier: auth::verifier(),
        auth_metrics: eventManagement_api::metrics::AuthMetrics::noop(),
        ticket_db: None,
        search_db: None,
    }
}

/// The real router, as `main.rs` builds it, on a test database.
pub fn app(conn: &DatabaseConnection) -> Router {
    app_with(conn, PAGINATION)
}

/// The real router reading venues from `venue_url` (a `VenueStub`).
pub fn app_with_venue(conn: &DatabaseConnection, venue_url: &str) -> Router {
    api::build_router(
        state_with_venue(conn.clone(), PAGINATION, venue_url),
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

/// The real router with explicit page sizes.
pub fn app_with(conn: &DatabaseConnection, pagination: PaginationConfig) -> Router {
    api::build_router(
        state_with(conn.clone(), pagination),
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

/// The real router behind a gateway that serves it under `base_path`
/// (`PUBLIC_BASE_PATH`) and strips that prefix.
pub fn app_with_base_path(conn: &DatabaseConnection, base_path: &str) -> Router {
    api::build_router(
        state_with(conn.clone(), PAGINATION),
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: base_path.to_string(),
        },
    )
}

/// Sends `request` through `app` and returns the status and the JSON body
/// (`Null` when the body is empty).
pub async fn send(
    app: &Router,
    request: axum::http::Request<axum::body::Body>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt;
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

/// A JSON request with an optional `Authorization` and `Idempotency-Key`.
pub fn json_request(
    method: &str,
    uri: &str,
    authorization: Option<&str>,
    idempotency_key: Option<&str>,
    body: &serde_json::Value,
) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(value) = authorization {
        builder = builder.header("authorization", value);
    }
    if let Some(key) = idempotency_key {
        builder = builder.header("idempotency-key", key);
    }
    builder
        .body(axum::body::Body::from(body.to_string()))
        .unwrap()
}

/// `POST /api/v1/events` as an organizer, with a fresh `Idempotency-Key`.
pub fn create_request(
    authorization: &str,
    body: &serde_json::Value,
) -> axum::http::Request<axum::body::Body> {
    json_request(
        "POST",
        "/api/v1/events",
        Some(authorization),
        Some(&uuid::Uuid::new_v4().to_string()),
        body,
    )
}

/// The number of events stored.
pub async fn event_count(conn: &DatabaseConnection) -> u64 {
    use sea_orm::{EntityTrait, PaginatorTrait};
    eventManagement_api::model::event::Entity::find()
        .count(conn)
        .await
        .unwrap()
}
