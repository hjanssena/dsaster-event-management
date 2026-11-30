//! Event use cases. Role, ownership and visibility are decided here, from the
//! caller's verified identity (ADR-007).

use std::sync::Arc;

use uuid::Uuid;

use crate::config::PaginationConfig;
use crate::core::error::AppError;
use crate::model::dtos::{
    EventDto, EventSummaryDto, MyEventSummaryDto, MyEventsQuery, PaginatedEventSummaryResponse,
    PaginatedMyEventSummaryResponse, PublicEventsQuery,
};
use crate::repository::{EventRepository, PublishedFilter};
use crate::service::Identity;

#[derive(Clone)]
pub struct EventService {
    repo: Arc<dyn EventRepository>,
    pagination: PaginationConfig,
}

impl EventService {
    pub fn new(repo: Arc<dyn EventRepository>, pagination: PaginationConfig) -> Self {
        Self { repo, pagination }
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
        let found = self.repo.list_published(filter, page, per_page).await?;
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
        if !caller.is_organizer() {
            return Err(AppError::Forbidden(
                "Only organizers have events".to_string(),
            ));
        }
        let (page, per_page) = self.page_and_size(query.page, query.per_page);
        let found = self
            .repo
            .list_by_organizer(caller.id, query.status, page, per_page)
            .await?;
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
