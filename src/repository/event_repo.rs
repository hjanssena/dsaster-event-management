//! Event data access on PostgreSQL (data model, ADR-011: no in-memory mock).

use std::collections::HashMap;

use async_trait::async_trait;
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect, sea_query::Expr,
};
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
    db: DatabaseConnection,
}

impl SeaOrmEventRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

/// Rows to skip before `page` (from 1), saturating for absurd page numbers.
fn offset(page: u64, per_page: u64) -> u64 {
    page.saturating_sub(1).saturating_mul(per_page)
}

#[derive(Debug, FromQueryResult)]
struct MinPrice {
    event_id: Uuid,
    min_price: Option<i64>,
}

#[async_trait]
impl EventRepository for SeaOrmEventRepository {
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<(event::Model, Vec<event_pricing_tier::Model>)>, AppError> {
        let Some(event) = event::Entity::find_by_id(id).one(&self.db).await? else {
            return Ok(None);
        };
        // Every read of zone prices ignores soft-deleted rows (data model §2). The
        // contract gives zones no order; `venue_zone_id` keeps it stable.
        let zones = event_pricing_tier::Entity::find()
            .filter(event_pricing_tier::Column::EventId.eq(id))
            .filter(event_pricing_tier::Column::DeletedAt.is_null())
            .order_by_asc(event_pricing_tier::Column::VenueZoneId)
            .all(&self.db)
            .await?;
        Ok(Some((event, zones)))
    }

    async fn list_published(
        &self,
        filter: PublishedFilter,
        page: u64,
        per_page: u64,
    ) -> Result<Page<(event::Model, Option<i64>)>, AppError> {
        // Published, and the show has not started by the database clock (ADR-002).
        let mut query = event::Entity::find()
            .filter(event::Column::PublishedAt.is_not_null())
            .filter(Expr::col(event::Column::EventStartsAt).gt(Expr::current_timestamp()));
        if let Some(venue_id) = filter.venue_id {
            query = query.filter(event::Column::VenueId.eq(venue_id));
        }
        if let Some(organizer_id) = filter.organizer_id {
            query = query.filter(event::Column::OrganizerId.eq(organizer_id));
        }

        let total_items = query.clone().count(&self.db).await?;
        let events = query
            .order_by_asc(event::Column::EventStartsAt)
            .order_by_asc(event::Column::Id)
            .offset(offset(page, per_page))
            .limit(per_page)
            .all(&self.db)
            .await?;
        if events.is_empty() {
            return Ok(Page {
                items: Vec::new(),
                total_items,
            });
        }

        // One grouped query for the whole page, never one per event.
        let ids: Vec<Uuid> = events.iter().map(|event| event.id).collect();
        let min_prices: HashMap<Uuid, Option<i64>> = event_pricing_tier::Entity::find()
            .select_only()
            .column(event_pricing_tier::Column::EventId)
            .column_as(
                Expr::col(event_pricing_tier::Column::Price).min(),
                "min_price",
            )
            .filter(event_pricing_tier::Column::EventId.is_in(ids))
            .filter(event_pricing_tier::Column::DeletedAt.is_null())
            .group_by(event_pricing_tier::Column::EventId)
            .into_model::<MinPrice>()
            .all(&self.db)
            .await?
            .into_iter()
            .map(|row| (row.event_id, row.min_price))
            .collect();

        let items = events
            .into_iter()
            .map(|event| {
                let min_price = min_prices.get(&event.id).copied().flatten();
                (event, min_price)
            })
            .collect();
        Ok(Page { items, total_items })
    }

    async fn list_by_organizer(
        &self,
        organizer_id: Uuid,
        status: Option<EventStatus>,
        page: u64,
        per_page: u64,
    ) -> Result<Page<event::Model>, AppError> {
        let mut query = event::Entity::find().filter(event::Column::OrganizerId.eq(organizer_id));
        if let Some(status) = status {
            query = query.filter(event::Column::Status.eq(status));
        }
        let total_items = query.clone().count(&self.db).await?;
        let items = query
            .order_by_desc(event::Column::UpdatedAt)
            .order_by_desc(event::Column::Id)
            .offset(offset(page, per_page))
            .limit(per_page)
            .all(&self.db)
            .await?;
        Ok(Page { items, total_items })
    }
}
