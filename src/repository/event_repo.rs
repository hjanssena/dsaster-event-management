//! Event data access on PostgreSQL (data model, ADR-011: no in-memory mock).

use async_trait::async_trait;
use sea_orm::DatabaseConnection;
use uuid::Uuid;

use crate::core::error::AppError;
use crate::model::event::{self, EventStatus};
use crate::model::event_pricing_tier;

/// Filters of the public list, combined with the visibility rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishedFilter {
    pub venue_id: Option<Uuid>,
    pub organizer_id: Option<Uuid>,
}

/// One page of a list and the number of matching events across all pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total_items: u64,
}

#[async_trait]
pub trait EventRepository: Send + Sync {
    /// An event and its active zones (soft-deleted zones excluded), whatever its state.
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<(event::Model, Vec<event_pricing_tier::Model>)>, AppError>;

    /// Published events whose show has not started (database clock), soonest first,
    /// each with its lowest active zone price. `page` starts at 1.
    async fn list_published(
        &self,
        filter: PublishedFilter,
        page: u64,
        per_page: u64,
    ) -> Result<Page<(event::Model, Option<i64>)>, AppError>;

    /// The organizer's events in any state, most recently updated first.
    async fn list_by_organizer(
        &self,
        organizer_id: Uuid,
        status: Option<EventStatus>,
        page: u64,
        per_page: u64,
    ) -> Result<Page<event::Model>, AppError>;
}

/// The repository on the service's database.
pub struct SeaOrmEventRepository {
    #[allow(dead_code)] // Read by the queries added with the read endpoints.
    db: DatabaseConnection,
}

impl SeaOrmEventRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl EventRepository for SeaOrmEventRepository {
    async fn find_by_id(
        &self,
        _id: Uuid,
    ) -> Result<Option<(event::Model, Vec<event_pricing_tier::Model>)>, AppError> {
        Ok(None)
    }

    async fn list_published(
        &self,
        _filter: PublishedFilter,
        _page: u64,
        _per_page: u64,
    ) -> Result<Page<(event::Model, Option<i64>)>, AppError> {
        Ok(Page {
            items: Vec::new(),
            total_items: 0,
        })
    }

    async fn list_by_organizer(
        &self,
        _organizer_id: Uuid,
        _status: Option<EventStatus>,
        _page: u64,
        _per_page: u64,
    ) -> Result<Page<event::Model>, AppError> {
        Ok(Page {
            items: Vec::new(),
            total_items: 0,
        })
    }
}
