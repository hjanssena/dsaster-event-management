//! Event data access on PostgreSQL (data model, ADR-011: no in-memory mock).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set, Statement,
    TransactionTrait, sea_query::Expr,
};
use uuid::Uuid;

use crate::core::error::AppError;
use crate::model::dtos::EventDto;
use crate::model::event::{self, EventStatus};
use crate::model::{event_pricing_tier, idempotency_key};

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

/// Show details of a new draft, already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub name: String,
    pub artist: Option<String>,
    pub tour: Option<String>,
    pub support_acts: Vec<String>,
    pub event_starts_at: Option<DateTime<Utc>>,
    pub doors_open_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
    pub poster_url: Option<String>,
}

/// The `Idempotency-Key` of a create, scoped to the organizer (data model §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyRecord {
    pub key: Uuid,
    /// SHA-256 hex of the request as parsed.
    pub request_hash: String,
    /// Records older than this are treated as unused.
    pub ttl_hours: i32,
}

/// What a create with an `Idempotency-Key` did.
#[derive(Debug, Clone, PartialEq)]
pub enum CreateOutcome {
    /// A new draft; the body is the `201` response.
    Created(serde_json::Value),
    /// The key was already used with the same request: its stored response.
    Replayed {
        status: u16,
        body: serde_json::Value,
    },
    /// The key was already used with a different request.
    Mismatch,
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

    /// Creates a draft under an `Idempotency-Key`, in one transaction with the key
    /// row, or returns the response stored for that key (data model §4, ADR-008).
    async fn create_draft(
        &self,
        organizer_id: Uuid,
        idempotency: IdempotencyRecord,
        new: NewEvent,
    ) -> Result<CreateOutcome, AppError>;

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

    async fn create_draft(
        &self,
        organizer_id: Uuid,
        idempotency: IdempotencyRecord,
        new: NewEvent,
    ) -> Result<CreateOutcome, AppError> {
        // A repeat that read no row because the first request rolled back between its
        // conflict and its read creates the draft itself, on one more attempt.
        for _ in 0..2 {
            let txn = self.db.begin().await?;
            // Expiry is exact per key, even between cleanup runs.
            txn.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM idempotency_keys WHERE organizer_id = $1 AND key = $2 \
                 AND created_at < now() - make_interval(hours => $3)",
                [
                    organizer_id.into(),
                    idempotency.key.into(),
                    idempotency.ttl_hours.into(),
                ],
            ))
            .await?;
            // Waits on an uncommitted row with the same key, bounded by statement_timeout.
            let inserted = txn
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "INSERT INTO idempotency_keys (organizer_id, key, request_hash) \
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING RETURNING key",
                    [
                        organizer_id.into(),
                        idempotency.key.into(),
                        idempotency.request_hash.clone().into(),
                    ],
                ))
                .await?
                .is_some();

            if inserted {
                let event = event::ActiveModel {
                    id: Set(Uuid::new_v4()),
                    organizer_id: Set(organizer_id),
                    name: Set(new.name.clone()),
                    artist: Set(new.artist.clone()),
                    tour: Set(new.tour.clone()),
                    support_acts: Set(new.support_acts.clone()),
                    event_starts_at: Set(new.event_starts_at),
                    doors_open_at: Set(new.doors_open_at),
                    description: Set(new.description.clone()),
                    poster_url: Set(new.poster_url.clone()),
                    ..Default::default()
                }
                .insert(&txn)
                .await?;
                let body = serde_json::to_value(EventDto::from_models(event, Vec::new()))
                    .map_err(|err| AppError::InternalServerError(err.to_string()))?;
                txn.execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "UPDATE idempotency_keys SET response_status = 201, response_body = $3 \
                     WHERE organizer_id = $1 AND key = $2",
                    [
                        organizer_id.into(),
                        idempotency.key.into(),
                        body.clone().into(),
                    ],
                ))
                .await?;
                txn.commit().await?;
                return Ok(CreateOutcome::Created(body));
            }

            txn.rollback().await?;
            let stored = idempotency_key::Entity::find_by_id((organizer_id, idempotency.key))
                .one(&self.db)
                .await?;
            match stored {
                Some(row) if row.request_hash != idempotency.request_hash => {
                    return Ok(CreateOutcome::Mismatch);
                }
                Some(row) => {
                    let status = row.response_status.unwrap_or(201);
                    return Ok(CreateOutcome::Replayed {
                        status: u16::try_from(status).unwrap_or(201),
                        body: row.response_body.unwrap_or(serde_json::Value::Null),
                    });
                }
                None => continue,
            }
        }
        Err(AppError::service_unavailable(
            "The create with this Idempotency-Key is still being retried",
        ))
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
