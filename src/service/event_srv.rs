use std::sync::Arc;

use chrono::Utc;
use uuid::Uuid;

use crate::config::PaginationConfig;
use crate::core::error::AppError;
use crate::model::dtos::{
    CreateEventRequestDto, EventConfirmationDto, EventResponseDto, EventUpdateChanges,
    MyEventsQueryDto, PaginatedOrganizerEventsResponse, PaginatedPublicEventsResponse,
    PublicEventsQueryDto, UpdateEventRequestDto,
};
use crate::repository::SeaOrmEventRepository;
use crate::service::request_time::parse_request_time;
use crate::service::{Identity, VenueClient};

fn validate_non_empty_text(value: String, field_label: &str) -> Result<String, AppError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest(format!(
            "{} cannot be empty",
            field_label
        )));
    }
    if trimmed.chars().count() > 200 {
        return Err(AppError::BadRequest(format!(
            "{} cannot exceed 200 characters",
            field_label
        )));
    }
    Ok(trimmed.to_string())
}

/// Business rules and use cases for events.
#[derive(Clone)]
pub struct EventService {
    repo: Arc<SeaOrmEventRepository>,
    venue_client: Arc<dyn VenueClient>,
    pagination: PaginationConfig,
}

impl EventService {
    pub fn new(
        repo: Arc<SeaOrmEventRepository>,
        venue_client: Arc<dyn VenueClient>,
        pagination: PaginationConfig,
    ) -> Self {
        Self {
            repo,
            venue_client,
            pagination,
        }
    }

    pub(crate) fn normalize_pagination(
        &self,
        page: Option<u64>,
        per_page: Option<u64>,
    ) -> (u64, u64) {
        let page = page.unwrap_or(1).max(1);
        let per_page = per_page
            .unwrap_or(self.pagination.default_page_size)
            .clamp(1, self.pagination.max_page_size);
        (page, per_page)
    }

    /// Returns one event if it is published, or if the caller is its owning organizer (ADR-007).
    pub async fn get_event_by_id(
        &self,
        id: Uuid,
        caller: Option<&Identity>,
    ) -> Result<EventResponseDto, AppError> {
        let Some(event) = self.repo.find_by_id(id).await? else {
            return Err(AppError::NotFound(format!(
                "Event with ID {} not found",
                id
            )));
        };

        if event.published_at.is_none()
            && !caller.is_some_and(|identity| {
                identity.is_organizer() && identity.id == event.organizer_id
            })
        {
            return Err(AppError::NotFound(format!(
                "Event with ID {} not found",
                id
            )));
        }

        Ok(event)
    }

    /// Lists published events whose show has not started yet, soonest first.
    pub async fn get_events(
        &self,
        query: PublicEventsQueryDto,
    ) -> Result<PaginatedPublicEventsResponse, AppError> {
        let (page, per_page) = self.normalize_pagination(query.page, query.per_page);
        self.repo
            .find_public_paginated(&query, page, per_page)
            .await
    }

    /// Lists all events owned by the authenticated organizer, most recently updated first.
    pub async fn get_my_events(
        &self,
        query: MyEventsQueryDto,
        caller: &Identity,
    ) -> Result<PaginatedOrganizerEventsResponse, AppError> {
        if !caller.is_organizer() {
            return Err(AppError::Forbidden(
                "Only organizers can view their events".to_string(),
            ));
        }

        if let Some(ref status) = query.status
            && !matches!(status.as_str(), "Draft" | "Scheduled")
        {
            return Err(AppError::BadRequest(
                "Invalid status filter: expected 'Draft' or 'Scheduled'".to_string(),
            ));
        }

        let (page, per_page) = self.normalize_pagination(query.page, query.per_page);
        self.repo
            .find_by_organizer_paginated(caller.id, query.status.as_deref(), page, per_page)
            .await
    }

    /// Transitional event creation until C1 replaces `POST /api/v1/events`.
    pub async fn create_event(
        &self,
        dto: CreateEventRequestDto,
        organizer: &Identity,
    ) -> Result<EventConfirmationDto, AppError> {
        if !organizer.is_organizer() {
            return Err(AppError::Forbidden(
                "Only organizers can register events".to_string(),
            ));
        }

        let date = parse_request_time(&dto.date, "date")?;

        validate_non_empty_text(dto.name.clone(), "Event name")?;
        validate_non_empty_text(dto.artist.clone(), "Artist name")?;

        if date <= Utc::now() {
            return Err(AppError::BadRequest(
                "Event date must be a valid future calendar date".to_string(),
            ));
        }

        let venue_exists = self.venue_client.verify_venue_exists(dto.venue_id).await?;
        if !venue_exists {
            return Err(AppError::UnprocessableEntity(
                "Venue does not exist or is invalid".to_string(),
            ));
        }

        let event_id = Uuid::new_v4();
        self.repo
            .create_event(&dto, date, event_id, organizer.id)
            .await
    }

    /// Transitional event update until C1 replaces `PATCH /api/v1/events/{id}`.
    pub async fn update_event(
        &self,
        id: Uuid,
        dto: UpdateEventRequestDto,
        organizer: &Identity,
    ) -> Result<EventResponseDto, AppError> {
        if !organizer.is_organizer() {
            return Err(AppError::Forbidden(
                "Only organizers can update events".to_string(),
            ));
        }

        let existing = match self.repo.find_by_id(id).await? {
            Some(event) if event.organizer_id == organizer.id => event,
            _ => {
                return Err(AppError::NotFound(format!(
                    "Event with ID {} not found",
                    id
                )));
            }
        };

        if dto.name.is_none()
            && dto.artist.is_none()
            && dto.date.is_none()
            && dto.venue_id.is_none()
        {
            return Err(AppError::BadRequest(
                "At least one updatable field must be provided".to_string(),
            ));
        }

        let name = dto
            .name
            .map(|value| validate_non_empty_text(value, "Event name"))
            .transpose()?;

        let artist = dto
            .artist
            .map(|value| validate_non_empty_text(value, "Artist name"))
            .transpose()?;

        let event_starts_at = match dto.date.as_ref() {
            Some(date) => {
                let parsed = parse_request_time(date, "date")?;
                if parsed <= Utc::now() {
                    return Err(AppError::BadRequest(
                        "Event date must be a valid future calendar date".to_string(),
                    ));
                }
                Some(parsed)
            }
            None => None,
        };

        if let Some(new_venue_id) = dto
            .venue_id
            .filter(|candidate| Some(*candidate) != existing.venue_id)
        {
            let venue_exists = self.venue_client.verify_venue_exists(new_venue_id).await?;
            if !venue_exists {
                return Err(AppError::UnprocessableEntity(
                    "Venue does not exist or is invalid".to_string(),
                ));
            }
        }

        let changes = EventUpdateChanges {
            name,
            artist,
            venue_id: dto.venue_id,
            event_starts_at,
        };

        self.repo
            .update_event(id, &changes)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Event with ID {} not found", id)))
    }
}
