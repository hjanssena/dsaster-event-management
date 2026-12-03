//! Event data access on PostgreSQL (data model, ADR-011: no in-memory mock).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbBackend,
    EntityTrait, FromQueryResult, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    Statement, TransactionTrait, sea_query::Expr,
};
use uuid::Uuid;

use opentelemetry::propagation::TextMapPropagator;
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::core::error::AppError;
use crate::model::dtos::{EventDto, EventMessage};
use crate::model::event::{self, EventStatus};
use crate::model::{event_pricing_tier, idempotency_key, outbox};
use crate::telemetry;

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

/// Active zones of an event, for the scheduling checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZoneSummary {
    /// Zones not soft-deleted.
    pub active: u64,
    /// Active zones without a price.
    pub unpriced: u64,
}

impl ZoneSummary {
    /// Counts the active zones and the unpriced ones among them.
    pub fn of(zones: &[event_pricing_tier::Model]) -> Self {
        ZoneSummary {
            active: zones.len() as u64,
            unpriced: zones.iter().filter(|zone| zone.price.is_none()).count() as u64,
        }
    }
}

/// A zone row to update in place: its id, the map's name, and a new price
/// (`None` keeps the current one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneUpdate {
    pub id: Uuid,
    pub name: String,
    pub price: Option<i64>,
}

/// A zone row to add: its `venue_zone_id`, the map's name and its price, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneInsert {
    pub venue_zone_id: String,
    pub name: String,
    pub price: Option<i64>,
}

/// The venue and zone writes of a venue save (ADR-001).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VenueWrites {
    pub venue_id: Uuid,
    pub venue_map_version: i32,
    /// Active zone rows to soft-delete.
    pub soft_delete: Vec<Uuid>,
    pub update: Vec<ZoneUpdate>,
    pub insert: Vec<ZoneInsert>,
}

/// Column changes of an accepted edit. `None` leaves a column as it is; for
/// nullable columns, `Some(None)` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventUpdate {
    pub name: Option<String>,
    pub artist: Option<Option<String>>,
    pub tour: Option<Option<String>>,
    pub support_acts: Option<Vec<String>>,
    pub event_starts_at: Option<Option<DateTime<Utc>>>,
    pub doors_open_at: Option<Option<DateTime<Utc>>>,
    pub description: Option<Option<String>>,
    pub poster_url: Option<Option<String>>,
    pub sale_starts_at: Option<DateTime<Utc>>,
    pub sale_ends_at: Option<DateTime<Utc>>,
    /// Scheduling: `Draft` to `Scheduled`. The update then also requires `status = 'Draft'`.
    pub schedule: bool,
    /// A venue save: the venue, its map version and the zone writes.
    pub venue: Option<VenueWrites>,
}

/// What the service decided for an editable event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Apply these changes and increment `version`.
    Apply(Box<EventUpdate>),
    /// Change nothing and return the event as it is.
    Unchanged,
}

/// Decides an edit from the event, read under its row lock, and its active zones.
/// An error rolls the edit back.
pub type Decide = Box<
    dyn FnOnce(&event::Model, &[event_pricing_tier::Model]) -> Result<Decision, AppError> + Send,
>;

/// What an edit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOutcome {
    /// The event after the edit, with its active zones.
    Updated(Box<event::Model>, Vec<event_pricing_tier::Model>),
    /// No such event for this organizer.
    NotFound,
    /// The event is `Scheduled` and its sales have opened (C5).
    Locked,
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

    /// Edits an event of `organizer_id` in one transaction: row lock, sale lock by
    /// the database clock, `decide`, conditional update with the version increment
    /// (design §3, ADR-002, ADR-004).
    async fn update_event(
        &self,
        id: Uuid,
        organizer_id: Uuid,
        visibility_lead_days: u32,
        decide: Decide,
    ) -> Result<EditOutcome, AppError>;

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

/// Writes the outbox row of a change: the message envelope with the full event at
/// its version (ADR-004). Callers run it in the transaction that made the change.
pub(crate) async fn write_outbox<C: ConnectionTrait>(
    conn: &C,
    event: &event::Model,
    zones: &[event_pricing_tier::Model],
    kind: &str,
    occurred_at: DateTime<Utc>,
) -> Result<(), AppError> {
    let dto = EventDto::from_models(event.clone(), zones.to_vec());
    let payload = serde_json::to_value(EventMessage::new(kind, dto, occurred_at))
        .map_err(|err| AppError::InternalServerError(err.to_string()))?;
    outbox::ActiveModel {
        event_id: Set(event.id),
        kind: Set(kind.to_string()),
        version: Set(event.version),
        payload: Set(payload),
        trace_context: Set(current_trace_context()),
        ..Default::default()
    }
    .insert(conn)
    .await?;
    Ok(())
}

/// The W3C context of the current span as a JSON object of headers, so the relay
/// can continue this trace when it sends the row (ADR-012). `None` outside a
/// traced span.
fn current_trace_context() -> Option<String> {
    let mut carrier: HashMap<String, String> = HashMap::new();
    telemetry::propagator().inject_context(&Span::current().context(), &mut carrier);
    if carrier.is_empty() {
        return None;
    }
    serde_json::to_string(&carrier).ok()
}

/// The active zones of an event, in the order reads use.
pub(crate) async fn active_zones<C: ConnectionTrait>(
    conn: &C,
    event_id: Uuid,
) -> Result<Vec<event_pricing_tier::Model>, AppError> {
    Ok(event_pricing_tier::Entity::find()
        .filter(event_pricing_tier::Column::EventId.eq(event_id))
        .filter(event_pricing_tier::Column::DeletedAt.is_null())
        .order_by_asc(event_pricing_tier::Column::VenueZoneId)
        .all(conn)
        .await?)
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
        let zones = active_zones(&self.db, id).await?;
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

    async fn update_event(
        &self,
        id: Uuid,
        organizer_id: Uuid,
        visibility_lead_days: u32,
        decide: Decide,
    ) -> Result<EditOutcome, AppError> {
        let txn = self.db.begin().await?;

        // 1. Row lock, and whether the sale lock allows edits, by the database clock.
        let Some(row) = txn
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT *, (status = 'Draft' OR sale_starts_at > now()) AS editable \
                 FROM events WHERE id = $1 AND organizer_id = $2 FOR UPDATE",
                [id.into(), organizer_id.into()],
            ))
            .await?
        else {
            return Ok(EditOutcome::NotFound);
        };
        let current = event::Model::from_query_result(&row, "")?;
        let editable: bool = row.try_get("", "editable")?;
        if !editable {
            return Ok(EditOutcome::Locked);
        }

        // 2. Active zones, for the scheduling checks and venue saves.
        let zones_now = active_zones(&txn, id).await?;

        // 3. The service's decision; an error rolls back.
        let update = match decide(&current, &zones_now)? {
            Decision::Unchanged => {
                txn.commit().await?;
                return Ok(EditOutcome::Updated(Box::new(current), zones_now));
            }
            Decision::Apply(update) => *update,
        };

        // 4. The lock check and the write are one statement (ADR-002).
        let schedule = update.schedule;
        let mut changes = <event::ActiveModel as Default>::default();
        if let Some(name) = update.name {
            changes.name = Set(name);
        }
        if let Some(artist) = update.artist {
            changes.artist = Set(artist);
        }
        if let Some(tour) = update.tour {
            changes.tour = Set(tour);
        }
        if let Some(acts) = update.support_acts {
            changes.support_acts = Set(acts);
        }
        if let Some(starts) = update.event_starts_at {
            changes.event_starts_at = Set(starts);
        }
        if let Some(doors) = update.doors_open_at {
            changes.doors_open_at = Set(doors);
        }
        if let Some(description) = update.description {
            changes.description = Set(description);
        }
        if let Some(url) = update.poster_url {
            changes.poster_url = Set(url);
        }
        if let Some(starts) = update.sale_starts_at {
            changes.sale_starts_at = Set(Some(starts));
        }
        if let Some(ends) = update.sale_ends_at {
            changes.sale_ends_at = Set(Some(ends));
        }
        if schedule {
            changes.status = Set(EventStatus::Scheduled);
        }
        if let Some(venue) = &update.venue {
            changes.venue_id = Set(Some(venue.venue_id));
            changes.venue_map_version = Set(Some(venue.venue_map_version));
        }
        let mut query = event::Entity::update_many()
            .set(changes)
            .col_expr(
                event::Column::Version,
                Expr::col(event::Column::Version).add(1),
            )
            .col_expr(event::Column::UpdatedAt, Expr::current_timestamp().into())
            .filter(event::Column::Id.eq(id))
            .filter(
                Condition::any()
                    .add(event::Column::Status.eq(EventStatus::Draft))
                    .add(Expr::col(event::Column::SaleStartsAt).gt(Expr::current_timestamp())),
            );
        if schedule {
            query = query.filter(event::Column::Status.eq(EventStatus::Draft));
        }
        let Some(updated) = query.exec_with_returning(&txn).await?.into_iter().next() else {
            // The database clock passed sale_starts_at since step 1.
            return Ok(EditOutcome::Locked);
        };

        // 4b. Zone writes of a venue save, after the lock passed (ADR-001). Soft
        //     deletes first, so a re-added zone never meets an active duplicate.
        if let Some(venue) = update.venue {
            if !venue.soft_delete.is_empty() {
                event_pricing_tier::Entity::update_many()
                    .col_expr(
                        event_pricing_tier::Column::DeletedAt,
                        Expr::current_timestamp().into(),
                    )
                    .col_expr(
                        event_pricing_tier::Column::UpdatedAt,
                        Expr::current_timestamp().into(),
                    )
                    .filter(event_pricing_tier::Column::Id.is_in(venue.soft_delete))
                    .exec(&txn)
                    .await?;
            }
            for zone in venue.update {
                let mut changes = event_pricing_tier::ActiveModel {
                    name: Set(zone.name),
                    ..Default::default()
                };
                if let Some(price) = zone.price {
                    changes.price = Set(Some(price));
                }
                event_pricing_tier::Entity::update_many()
                    .set(changes)
                    .col_expr(
                        event_pricing_tier::Column::UpdatedAt,
                        Expr::current_timestamp().into(),
                    )
                    .filter(event_pricing_tier::Column::Id.eq(zone.id))
                    .exec(&txn)
                    .await?;
            }
            for zone in venue.insert {
                event_pricing_tier::ActiveModel {
                    id: Set(Uuid::new_v4()),
                    event_id: Set(id),
                    venue_zone_id: Set(zone.venue_zone_id),
                    name: Set(zone.name),
                    price: Set(zone.price),
                    ..Default::default()
                }
                .insert(&txn)
                .await?;
            }
        }

        // 5. A scheduled event that reached its visibility moment is published by
        //    this request, without a second version increment (ADR-003).
        let published_now =
            if updated.status == EventStatus::Scheduled && updated.published_at.is_none() {
                let lead_days = i32::try_from(visibility_lead_days).unwrap_or(i32::MAX);
                match txn
                    .query_one(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "UPDATE events SET published_at = now() \
                     WHERE id = $1 AND status = 'Scheduled' AND published_at IS NULL \
                     AND sale_starts_at <= now() + make_interval(hours => 24 * $2) \
                     RETURNING *",
                        [id.into(), lead_days.into()],
                    ))
                    .await?
                {
                    Some(row) => Some(event::Model::from_query_result(&row, "")?),
                    None => None,
                }
            } else {
                None
            };

        // 6. The outbox row, decided from this edit's own rows (ADR-004).
        let zones = active_zones(&txn, id).await?;
        let (event, message) = match published_now {
            Some(published) => {
                let occurred_at = published.published_at.unwrap_or(published.updated_at);
                (published, Some((outbox::EVENT_PUBLISHED, occurred_at)))
            }
            None if updated.published_at.is_some() => {
                let occurred_at = updated.updated_at;
                (updated, Some((outbox::EVENT_UPDATED, occurred_at)))
            }
            None => (updated, None),
        };
        if let Some((kind, occurred_at)) = message {
            write_outbox(&txn, &event, &zones, kind, occurred_at).await?;
        }

        // 7. Commit and return the event with its active zones.
        txn.commit().await?;
        Ok(EditOutcome::Updated(Box::new(event), zones))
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
