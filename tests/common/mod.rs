//! Shared test helpers. Each test binary uses only part of them.
#![allow(dead_code)]

pub mod auth;
pub mod db;
pub mod fixtures;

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

/// The service's state on a test database, with the real repository and verifier.
pub fn state_with(conn: DatabaseConnection, pagination: PaginationConfig) -> AppState {
    let repo = Arc::new(SeaOrmEventRepository::new(conn.clone()));
    AppState {
        db: conn,
        event_service: Arc::new(EventService::new(repo, pagination)),
        token_verifier: auth::verifier(),
        ticket_db: None,
        search_db: None,
    }
}

/// The real router, as `main.rs` builds it, on a test database.
pub fn app(conn: &DatabaseConnection) -> Router {
    app_with(conn, PAGINATION)
}

/// The real router with explicit page sizes.
pub fn app_with(conn: &DatabaseConnection, pagination: PaginationConfig) -> Router {
    api::build_router(
        state_with(conn.clone(), pagination),
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
        },
    )
}
