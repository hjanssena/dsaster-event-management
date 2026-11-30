use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, ModelTrait,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
};
use uuid::Uuid;

use crate::core::error::AppError;
use crate::model::{
    dtos::{
        CreateEventRequestDto, DEFAULT_CURRENCY, EventConfirmationDto, EventResponseDto,
        EventUpdateChanges, EventZoneDto, OrganizerEventSummaryDto,
        PaginatedOrganizerEventsResponse, PaginatedPublicEventsResponse, PaginatedResponseDto,
        PublicEventSummaryDto, PublicEventsQueryDto, SalesWindowDto,
    },
    event, event_pricing_tier,
};

fn sales_window_from(
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
) -> Option<SalesWindowDto> {
    match (starts_at, ends_at) {
        (Some(starts_at), Some(ends_at)) => Some(SalesWindowDto { starts_at, ends_at }),
        _ => None,
    }
}

fn event_to_response(model: event::Model, zones: Vec<EventZoneDto>) -> EventResponseDto {
    let sales_window = sales_window_from(model.sale_starts_at, model.sale_ends_at);
    EventResponseDto {
        id: model.id,
        version: model.version,
        status: model.status,
        organizer_id: model.organizer_id,
        name: model.name,
        artist: model.artist,
        tour: model.tour,
        support_acts: model.support_acts,
        event_starts_at: model.event_starts_at,
        doors_open_at: model.doors_open_at,
        description: model.description,
        poster_url: model.poster_url,
        venue_id: model.venue_id,
        venue_map_version: model.venue_map_version,
        currency: DEFAULT_CURRENCY.to_string(),
        zones,
        sales_window,
        published_at: model.published_at,
        created_at: model.created_at,
        updated_at: model.updated_at,
    }
}

async fn load_event_aggregate<C: ConnectionTrait>(
    conn: &C,
    event_model: event::Model,
) -> Result<EventResponseDto, AppError> {
    let zones = event_model
        .find_related(event_pricing_tier::Entity)
        .filter(event_pricing_tier::Column::DeletedAt.is_null())
        .order_by_asc(event_pricing_tier::Column::CreatedAt)
        .order_by_asc(event_pricing_tier::Column::VenueZoneId)
        .all(conn)
        .await?
        .into_iter()
        .map(|tier| EventZoneDto {
            venue_zone_id: tier.venue_zone_id,
            name: tier.name,
            price: tier.price,
        })
        .collect();

    Ok(event_to_response(event_model, zones))
}

fn map_public_summary(
    ev: event::Model,
    min_price: Option<i64>,
) -> Result<PublicEventSummaryDto, AppError> {
    let artist = ev.artist.ok_or_else(|| {
        AppError::InternalServerError("Published event is missing artist".to_string())
    })?;
    let event_starts_at = ev.event_starts_at.ok_or_else(|| {
        AppError::InternalServerError("Published event is missing event_starts_at".to_string())
    })?;
    let venue_id = ev.venue_id.ok_or_else(|| {
        AppError::InternalServerError("Published event is missing venue_id".to_string())
    })?;
    let sales_window = sales_window_from(ev.sale_starts_at, ev.sale_ends_at).ok_or_else(|| {
        AppError::InternalServerError("Published event is missing sales_window".to_string())
    })?;

    Ok(PublicEventSummaryDto {
        id: ev.id,
        name: ev.name,
        artist,
        event_starts_at,
        venue_id,
        poster_url: ev.poster_url,
        min_price,
        currency: DEFAULT_CURRENCY.to_string(),
        sales_window,
    })
}

/// PostgreSQL-backed event repository using SeaORM.
pub struct SeaOrmEventRepository {
    db: DatabaseConnection,
}

impl SeaOrmEventRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<EventResponseDto>, AppError> {
        let Some(event_model) = event::Entity::find_by_id(id).one(&self.db).await? else {
            return Ok(None);
        };

        load_event_aggregate(&self.db, event_model).await.map(Some)
    }

    /// Lists published events whose show has not started yet, soonest first.
    /// Fetches active `min_price` across the entire page in a single batched query.
    pub async fn find_public_paginated(
        &self,
        query: &PublicEventsQueryDto,
        page: u64,
        per_page: u64,
    ) -> Result<PaginatedPublicEventsResponse, AppError> {
        let mut select = event::Entity::find()
            .filter(event::Column::PublishedAt.is_not_null())
            .filter(Expr::col(event::Column::EventStartsAt).gt(Expr::cust("now()")));

        if let Some(venue_id) = query.venue_id {
            select = select.filter(event::Column::VenueId.eq(venue_id));
        }
        if let Some(organizer_id) = query.organizer_id {
            select = select.filter(event::Column::OrganizerId.eq(organizer_id));
        }

        select = select
            .order_by_asc(event::Column::EventStartsAt)
            .order_by_asc(event::Column::Id);

        let paginator = select.paginate(&self.db, per_page);
        let total_items = paginator.num_items().await?;
        let total_pages = if total_items == 0 {
            0
        } else {
            total_items.div_ceil(per_page)
        };

        let events_page = if total_items == 0 || (page - 1) >= total_pages {
            Vec::new()
        } else {
            paginator.fetch_page(page - 1).await?
        };

        let min_prices = self.load_min_prices(&events_page).await?;

        let mut items = Vec::with_capacity(events_page.len());
        for ev in events_page {
            let min_price = min_prices.get(&ev.id).copied();
            items.push(map_public_summary(ev, min_price)?);
        }

        Ok(PaginatedResponseDto {
            items,
            page,
            per_page,
            total_items,
            total_pages,
        })
    }

    /// Lists all events owned by `organizer_id` in any state, most recently updated first.
    pub async fn find_by_organizer_paginated(
        &self,
        organizer_id: Uuid,
        status: Option<&str>,
        page: u64,
        per_page: u64,
    ) -> Result<PaginatedOrganizerEventsResponse, AppError> {
        let mut select = event::Entity::find().filter(event::Column::OrganizerId.eq(organizer_id));

        if let Some(status) = status {
            select = select.filter(event::Column::Status.eq(status));
        }

        select = select
            .order_by_desc(event::Column::UpdatedAt)
            .order_by_desc(event::Column::Id);

        let paginator = select.paginate(&self.db, per_page);
        let total_items = paginator.num_items().await?;
        let total_pages = if total_items == 0 {
            0
        } else {
            total_items.div_ceil(per_page)
        };

        let events_page = if total_items == 0 || (page - 1) >= total_pages {
            Vec::new()
        } else {
            paginator.fetch_page(page - 1).await?
        };

        let items = events_page
            .into_iter()
            .map(|ev| OrganizerEventSummaryDto {
                id: ev.id,
                version: ev.version,
                status: ev.status,
                name: ev.name,
                artist: ev.artist,
                event_starts_at: ev.event_starts_at,
                venue_id: ev.venue_id,
                poster_url: ev.poster_url,
                sales_window: sales_window_from(ev.sale_starts_at, ev.sale_ends_at),
                published_at: ev.published_at,
                updated_at: ev.updated_at,
            })
            .collect();

        Ok(PaginatedResponseDto {
            items,
            page,
            per_page,
            total_items,
            total_pages,
        })
    }

    async fn load_min_prices(
        &self,
        events: &[event::Model],
    ) -> Result<HashMap<Uuid, i64>, AppError> {
        if events.is_empty() {
            return Ok(HashMap::new());
        }

        let event_ids: Vec<Uuid> = events.iter().map(|ev| ev.id).collect();
        let rows: Vec<(Uuid, Option<i64>)> = event_pricing_tier::Entity::find()
            .select_only()
            .column(event_pricing_tier::Column::EventId)
            .column_as(event_pricing_tier::Column::Price.min(), "min_price")
            .filter(event_pricing_tier::Column::EventId.is_in(event_ids))
            .filter(event_pricing_tier::Column::DeletedAt.is_null())
            .filter(event_pricing_tier::Column::Price.is_not_null())
            .group_by(event_pricing_tier::Column::EventId)
            .into_tuple()
            .all(&self.db)
            .await?;

        Ok(rows
            .into_iter()
            .filter_map(|(event_id, min_price)| min_price.map(|price| (event_id, price)))
            .collect())
    }

    /// Transitional event creation on the flattened `events` table until C1 replaces `POST`.
    pub async fn create_event(
        &self,
        dto: &CreateEventRequestDto,
        date: DateTime<Utc>,
        event_id: Uuid,
        organizer_id: Uuid,
    ) -> Result<EventConfirmationDto, AppError> {
        let now = Utc::now();
        let status = "Draft".to_string();
        let trimmed_name = dto.name.trim().to_string();
        let trimmed_artist = dto.artist.trim().to_string();

        let event_active = event::ActiveModel {
            id: Set(event_id),
            organizer_id: Set(organizer_id),
            venue_id: Set(Some(dto.venue_id)),
            venue_map_version: Set(Some(1)),
            name: Set(trimmed_name.clone()),
            artist: Set(Some(trimmed_artist.clone())),
            tour: Set(None),
            support_acts: Set(Vec::new()),
            description: Set(dto.description.clone()),
            poster_url: Set(None),
            event_starts_at: Set(Some(date)),
            doors_open_at: Set(None),
            sale_starts_at: Set(None),
            sale_ends_at: Set(None),
            status: Set(status.clone()),
            version: Set(1),
            published_at: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        };
        event_active.insert(&self.db).await?;

        Ok(EventConfirmationDto {
            id: event_id,
            message: "Event created successfully".to_string(),
            name: trimmed_name,
            artist: trimmed_artist,
            date,
            venue_id: dto.venue_id,
            status,
            created_at: now,
        })
    }

    /// Transitional event update on the flattened `events` table until C1 replaces `PATCH`.
    pub async fn update_event(
        &self,
        id: Uuid,
        changes: &EventUpdateChanges,
    ) -> Result<Option<EventResponseDto>, AppError> {
        let now = Utc::now();
        let tx = self.db.begin().await?;

        let Some(event_model) = event::Entity::find_by_id(id).one(&tx).await? else {
            return Ok(None);
        };

        let next_version = event_model.version + 1;
        let existing_map_version = event_model.venue_map_version;
        let mut event_active: event::ActiveModel = event_model.into();

        if let Some(ref name) = changes.name {
            event_active.name = Set(name.clone());
        }
        if let Some(ref artist) = changes.artist {
            event_active.artist = Set(Some(artist.clone()));
        }
        if let Some(venue_id) = changes.venue_id {
            event_active.venue_id = Set(Some(venue_id));
            event_active.venue_map_version = Set(Some(existing_map_version.unwrap_or(1)));
        }
        if let Some(event_starts_at) = changes.event_starts_at {
            event_active.event_starts_at = Set(Some(event_starts_at));
        }
        event_active.version = Set(next_version);
        event_active.updated_at = Set(now);

        let updated_event = event_active.update(&tx).await?;
        let aggregate = load_event_aggregate(&tx, updated_event).await?;
        tx.commit().await?;

        Ok(Some(aggregate))
    }
}
