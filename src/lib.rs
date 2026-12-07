#![allow(non_snake_case)]

use sea_orm::DatabaseConnection;
use std::sync::Arc;

pub mod api;
pub mod config;
pub mod core;
pub mod db;
pub mod metrics;
pub mod migration;
pub mod model;
pub mod openapi;
pub mod repository;
pub mod service;
pub mod telemetry;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub event_service: Arc<service::EventService>,
    /// Verifies bearer tokens for the auth extractors (ADR-007).
    pub token_verifier: Arc<dyn service::TokenVerifier>,
    /// Counts missing bearer tokens on protected endpoints (ADR-012).
    pub auth_metrics: metrics::AuthMetrics,
    pub ticket_db: Option<DatabaseConnection>,
    pub search_db: Option<DatabaseConnection>,
}
