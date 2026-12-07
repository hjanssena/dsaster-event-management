//! Event use cases. Role, ownership and visibility are decided here, from the
//! caller's verified identity (ADR-007).

use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::config::PaginationConfig;
use crate::core::error::AppError;
use crate::metrics::{DbMetrics, EditRejectionReason, EventMetrics};
use crate::model::dtos::{
    CreateEventRequest, EventDto, EventSummaryDto, MyEventSummaryDto, MyEventsQuery,
    PaginatedEventSummaryResponse, PaginatedMyEventSummaryResponse, PatchEventRequest,
    PublicEventsQuery, SalesWindowRequest, SetVenueRequest,
};
use crate::model::event::EventStatus;
use crate::repository::{
    CreateOutcome, Decide, Decision, EditOutcome, EventRepository, EventUpdate, IdempotencyRecord,
    NewEvent, PublishedFilter, ZoneSummary,
};
use crate::service::event_rules::{self, ShowDetails};
use crate::service::{Identity, VenueClient};

/// The response to a create: `201` for a new draft, or the stored response of a
/// repeat with the same `Idempotency-Key`.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

impl From<ShowDetails> for NewEvent {
    fn from(details: ShowDetails) -> Self {
        NewEvent {
            name: details.name,
            artist: details.artist,
            tour: details.tour,
            support_acts: details.support_acts,
            event_starts_at: details.event_starts_at,
            doors_open_at: details.doors_open_at,
            description: details.description,
            poster_url: details.poster_url,
        }
    }
}

/// SHA-256 hex of the validated request, so field order, whitespace and trimming
/// do not change it (data model §4).
fn request_hash(details: &ShowDetails) -> Result<String, AppError> {
    let bytes = serde_json::to_vec(details)
        .map_err(|err| AppError::InternalServerError(err.to_string()))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[derive(Clone)]
pub struct EventService {
    repo: Arc<dyn EventRepository>,
    pagination: PaginationConfig,
    /// `EVENT_VISIBILITY_LEAD_DAYS`: days before sales open when an event is published (C6).
    visibility_lead_days: u32,
    /// `IDEMPOTENCY_KEY_TTL_HOURS`, in whole hours.
    idempotency_ttl_hours: i32,
    /// Reads venues and their seat maps (C2).
    venue_client: Arc<dyn VenueClient>,
    /// Counts rejected authoring/edit operations by reason (ADR-012).
    event_metrics: EventMetrics,
    /// Counts PostgreSQL connection pool acquire timeouts (ADR-012).
    db_metrics: DbMetrics,
}

impl EventService {
    pub fn new(
        repo: Arc<dyn EventRepository>,
        pagination: PaginationConfig,
        visibility_lead_days: u32,
        idempotency_key_ttl: Duration,
        venue_client: Arc<dyn VenueClient>,
    ) -> Self {
        Self::with_metrics(
            repo,
            pagination,
            visibility_lead_days,
            idempotency_key_ttl,
            venue_client,
            EventMetrics::noop(),
            DbMetrics::noop(),
        )
    }

    /// Like [`EventService::new`], wiring edit rejection and database pool
    /// acquire timeout counters (ADR-012).
    pub fn with_metrics(
        repo: Arc<dyn EventRepository>,
        pagination: PaginationConfig,
        visibility_lead_days: u32,
        idempotency_key_ttl: Duration,
        venue_client: Arc<dyn VenueClient>,
        event_metrics: EventMetrics,
        db_metrics: DbMetrics,
    ) -> Self {
        let hours = idempotency_key_ttl.as_secs() / 3600;
        Self {
            repo,
            pagination,
            visibility_lead_days,
            idempotency_ttl_hours: i32::try_from(hours).unwrap_or(i32::MAX),
            venue_client,
            event_metrics,
            db_metrics,
        }
    }

    fn observe_db<T>(&self, result: Result<T, AppError>) -> Result<T, AppError> {
        if let Err(err) = &result
            && err.is_pool_acquire_timeout()
        {
            self.db_metrics.record_acquire_timeout();
        }
        result
    }

    fn observe_edit<T>(&self, result: Result<T, AppError>) -> Result<T, AppError> {
        if let Err(err) = &result {
            match err {
                AppError::Conflict(_) => {
                    self.event_metrics
                        .record_edit_rejected(EditRejectionReason::Locked);
                }
                AppError::UnprocessableEntity(_) | AppError::BadRequest(_) => {
                    self.event_metrics
                        .record_edit_rejected(EditRejectionReason::Validation);
                }
                AppError::NotFound(_) => {
                    self.event_metrics
                        .record_edit_rejected(EditRejectionReason::NotFound);
                }
                AppError::Forbidden(_) => {
                    self.event_metrics
                        .record_edit_rejected(EditRejectionReason::Forbidden);
                }
                _ if err.is_pool_acquire_timeout() => {
                    self.db_metrics.record_acquire_timeout();
                }
                _ => {}
            }
        }
        result
    }

    fn require_organizer(caller: &Identity) -> Result<(), AppError> {
        if caller.is_organizer() {
            Ok(())
        } else {
            Err(AppError::Forbidden(
                "Only organizers can manage events".to_string(),
            ))
        }
    }

    /// Creates a draft for the caller (C1). A repeat with the same
    /// `Idempotency-Key` and request returns the first response (ADR-008).
    pub async fn create_event(
        &self,
        caller: &Identity,
        key: Uuid,
        request: CreateEventRequest,
    ) -> Result<CreateResponse, AppError> {
        self.observe_edit(self.create_event_inner(caller, key, request).await)
    }

    async fn create_event_inner(
        &self,
        caller: &Identity,
        key: Uuid,
        request: CreateEventRequest,
    ) -> Result<CreateResponse, AppError> {
        Self::require_organizer(caller)?;
        // Validated before the key is stored, so a rejected create keeps no key.
        let details = event_rules::validate_create(&request)?;
        let idempotency = IdempotencyRecord {
            key,
            request_hash: request_hash(&details)?,
            ttl_hours: self.idempotency_ttl_hours,
        };
        match self
            .repo
            .create_draft(caller.id, idempotency, details.into())
            .await?
        {
            CreateOutcome::Created(body) => Ok(CreateResponse { status: 201, body }),
            CreateOutcome::Replayed { status, body } => Ok(CreateResponse { status, body }),
            CreateOutcome::Mismatch => Err(AppError::UnprocessableEntity(
                "This Idempotency-Key was already used with a different request".to_string(),
            )),
        }
    }

    /// `page` defaults to 1 (0 counts as 1); `per_page` defaults to
    /// `EVENTS_PAGE_SIZE_DEFAULT` and is clamped to 1 through `EVENTS_PAGE_SIZE_MAX`.
    fn page_and_size(&self, page: Option<u64>, per_page: Option<u64>) -> (u64, u64) {
        let page = page.unwrap_or(1).max(1);
        let per_page = per_page
            .unwrap_or(self.pagination.default_page_size)
            .clamp(1, self.pagination.max_page_size);
        (page, per_page)
    }

    fn locked() -> AppError {
        AppError::Conflict("Event locked: its sales have opened".to_string())
    }

    fn not_found(id: Uuid) -> AppError {
        AppError::NotFound(format!("Event with ID {id} not found"))
    }

    /// One event. A published event is returned to anyone; an unpublished one only to
    /// its owner's organizer token. Everyone else gets the same `404` as a missing id.
    pub async fn get_event(
        &self,
        id: Uuid,
        caller: Option<&Identity>,
    ) -> Result<EventDto, AppError> {
        self.observe_db(self.get_event_inner(id, caller).await)
    }

    async fn get_event_inner(
        &self,
        id: Uuid,
        caller: Option<&Identity>,
    ) -> Result<EventDto, AppError> {
        let (event, zones) = self
            .repo
            .find_by_id(id)
            .await?
            .ok_or_else(|| Self::not_found(id))?;

        let is_owner =
            caller.is_some_and(|caller| caller.is_organizer() && caller.id == event.organizer_id);
        if event.published_at.is_none() && !is_owner {
            return Err(Self::not_found(id));
        }
        Ok(EventDto::from_models(event, zones))
    }

    /// Runs an edit of the caller's event and maps its outcome: `404` for no such
    /// event of the caller, `409` once sales opened (C5).
    async fn edit(
        &self,
        caller: &Identity,
        id: Uuid,
        decide: Decide,
    ) -> Result<EventDto, AppError> {
        Self::require_organizer(caller)?;
        match self
            .repo
            .update_event(id, caller.id, self.visibility_lead_days, decide)
            .await?
        {
            EditOutcome::Updated(event, zones) => Ok(EventDto::from_models(*event, zones)),
            EditOutcome::NotFound => Err(Self::not_found(id)),
            EditOutcome::Locked => Err(Self::locked()),
        }
    }

    /// Edits show details (C1). Fields left out stay; `null` clears optional ones.
    pub async fn patch_event(
        &self,
        caller: &Identity,
        id: Uuid,
        request: PatchEventRequest,
    ) -> Result<EventDto, AppError> {
        let decide: Decide = Box::new(move |current, _zones| {
            let change = event_rules::validate_patch(&request, current)?;
            Ok(Decision::Apply(Box::new(change.into())))
        });
        self.observe_edit(self.edit(caller, id, decide).await)
    }

    /// Sets the sales window (C3), checked against the server clock.
    pub async fn set_sales_window(
        &self,
        caller: &Identity,
        id: Uuid,
        request: SalesWindowRequest,
    ) -> Result<EventDto, AppError> {
        let decide: Decide = Box::new(move |current, _zones| {
            let (starts_at, ends_at) =
                event_rules::validate_sales_window(&request, current, chrono::Utc::now())?;
            Ok(Decision::Apply(Box::new(EventUpdate {
                sale_starts_at: Some(starts_at),
                sale_ends_at: Some(ends_at),
                ..EventUpdate::default()
            })))
        });
        self.observe_edit(self.edit(caller, id, decide).await)
    }

    /// Saves the venue and its zone prices from the venue's latest seat map (C2,
    /// ADR-001). Venue Service is read before the event is locked for the edit.
    pub async fn set_venue(
        &self,
        caller: &Identity,
        id: Uuid,
        request: SetVenueRequest,
    ) -> Result<EventDto, AppError> {
        self.observe_edit(self.set_venue_inner(caller, id, request).await)
    }

    async fn set_venue_inner(
        &self,
        caller: &Identity,
        id: Uuid,
        request: SetVenueRequest,
    ) -> Result<EventDto, AppError> {
        Self::require_organizer(caller)?;
        let prices = event_rules::validate_zone_prices(&request.zones)?;

        // A request that can only get 404 or 409 does not call Venue Service. The
        // edit checks both again, the lock by the database clock.
        match self.repo.find_by_id(id).await? {
            Some((event, _)) if event.organizer_id == caller.id => {
                let opened = event
                    .sale_starts_at
                    .is_some_and(|starts| starts <= chrono::Utc::now());
                if event.status == EventStatus::Scheduled && opened {
                    return Err(Self::locked());
                }
            }
            _ => return Err(Self::not_found(id)),
        }

        let venue_id = request.venue_id;
        let map = self
            .venue_client
            .latest_map(venue_id, caller.token.as_str())
            .await?;
        let decide: Decide = Box::new(move |current, zones| {
            let writes = event_rules::plan_venue_save(current, zones, venue_id, &map, &prices)?;
            Ok(Decision::Apply(Box::new(EventUpdate {
                venue: Some(writes),
                ..EventUpdate::default()
            })))
        });
        self.edit(caller, id, decide).await
    }

    /// Schedules a draft when every C4 check passes. An event that is already
    /// `Scheduled` is returned unchanged until its sales open (C4, C5).
    pub async fn schedule_event(&self, caller: &Identity, id: Uuid) -> Result<EventDto, AppError> {
        let decide: Decide = Box::new(move |current, zones| {
            if current.status == EventStatus::Scheduled {
                return Ok(Decision::Unchanged);
            }
            event_rules::check_schedulable(current, ZoneSummary::of(zones), chrono::Utc::now())?;
            Ok(Decision::Apply(Box::new(EventUpdate {
                schedule: true,
                ..EventUpdate::default()
            })))
        });
        self.observe_edit(self.edit(caller, id, decide).await)
    }

    /// The public list: published events whose show has not started, soonest first.
    pub async fn list_events(
        &self,
        query: PublicEventsQuery,
    ) -> Result<PaginatedEventSummaryResponse, AppError> {
        let (page, per_page) = self.page_and_size(query.page, query.per_page);
        let filter = PublishedFilter {
            venue_id: query.venue_id,
            organizer_id: query.organizer_id,
        };
        let found = self.observe_db(self.repo.list_published(filter, page, per_page).await)?;
        let items = found
            .items
            .into_iter()
            .map(|(event, min_price)| EventSummaryDto::from_model(event, min_price))
            .collect();
        Ok(PaginatedEventSummaryResponse::new(
            items,
            page,
            per_page,
            found.total_items,
        ))
    }

    /// The caller's own events in any state, most recently updated first.
    pub async fn list_my_events(
        &self,
        caller: &Identity,
        query: MyEventsQuery,
    ) -> Result<PaginatedMyEventSummaryResponse, AppError> {
        Self::require_organizer(caller)?;
        let (page, per_page) = self.page_and_size(query.page, query.per_page);
        let found = self.observe_db(
            self.repo
                .list_by_organizer(caller.id, query.status, page, per_page)
                .await,
        )?;
        let items = found
            .items
            .into_iter()
            .map(MyEventSummaryDto::from)
            .collect();
        Ok(PaginatedMyEventSummaryResponse::new(
            items,
            page,
            per_page,
            found.total_items,
        ))
    }
}
