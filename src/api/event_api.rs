use axum::{Json, Router, body::Bytes, extract::State, http::StatusCode, routing::get};
use uuid::Uuid;

use crate::AppState;
use crate::api::auth::{Authenticated, MaybeAuthenticated};
use crate::api::extract::{ApiJson, ApiPath, ApiQuery};
use crate::core::error::AppError;
#[allow(unused_imports)]
use crate::core::error::ErrorResponseDto;
use crate::model::dtos::{
    CreateEventRequestDto, EventConfirmationDto, EventResponseDto, MyEventsQueryDto,
    PaginatedOrganizerEventsResponse, PaginatedPublicEventsResponse, PublicEventsQueryDto,
    UpdateEventRequestDto,
};

const SERVER_OWNED_EVENT_FIELDS: &[&str] = &[
    "id",
    "organizer_id",
    "organizerId",
    "status",
    "created_at",
    "createdAt",
    "updated_at",
    "updatedAt",
    "version",
    "published_at",
    "publishedAt",
];

fn parse_update_event_payload(body: &[u8]) -> Result<UpdateEventRequestDto, AppError> {
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| AppError::BadRequest("Invalid JSON request body".to_string()))?;

    let object = value
        .as_object()
        .ok_or_else(|| AppError::BadRequest("Request body must be a JSON object".to_string()))?;

    for field in SERVER_OWNED_EVENT_FIELDS {
        if object.contains_key(*field) {
            return Err(AppError::BadRequest(format!(
                "Server-owned field '{}' cannot be modified",
                field
            )));
        }
    }

    serde_json::from_value::<UpdateEventRequestDto>(value)
        .map_err(|err| AppError::BadRequest(format!("Invalid update payload: {}", err)))
}

/// Get one event by UUID.
///
/// Published events are readable by anyone. Unpublished events are readable only by their owning organizer's token; everyone else receives 404.
#[utoipa::path(
    get,
    path = "/api/v1/events/{id}",
    params(
        ("id" = Uuid, Path, description = "Unique event UUID")
    ),
    responses(
        (status = 200, description = "Full event object", body = EventResponseDto),
        (status = 400, description = "Malformed UUID path parameter", body = ErrorResponseDto),
        (status = 404, description = "Event not found or not visible to the caller", body = ErrorResponseDto),
        (status = 503, description = "Request timeout or database unavailable", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(
        (),
        ("bearer_auth" = [])
    ),
    tag = "events"
)]
pub async fn get_event_by_id(
    State(state): State<AppState>,
    MaybeAuthenticated(caller): MaybeAuthenticated,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<EventResponseDto>, AppError> {
    let event = state
        .event_service
        .get_event_by_id(id, caller.as_ref())
        .await?;
    Ok(Json(event))
}

/// List published upcoming events, soonest first.
///
/// Public endpoint returning only published events whose show has not started yet. Filters by venue_id and organizer_id; has no status filter.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    params(
        PublicEventsQueryDto
    ),
    responses(
        (status = 200, description = "Paginated list of published upcoming events", body = PaginatedPublicEventsResponse),
        (status = 400, description = "Malformed query value, such as a non-numeric page or invalid UUID", body = ErrorResponseDto),
        (status = 503, description = "Request timeout or database unavailable", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    tag = "events"
)]
pub async fn get_events(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<PublicEventsQueryDto>,
) -> Result<Json<PaginatedPublicEventsResponse>, AppError> {
    let result = state.event_service.get_events(query).await?;
    Ok(Json(result))
}

/// List the authenticated organizer's events across all states, most recently updated first.
///
/// Requires an organizer bearer token. Supports optional `status` filter (`Draft` or `Scheduled`).
#[utoipa::path(
    get,
    path = "/api/v1/events/mine",
    params(
        MyEventsQueryDto
    ),
    responses(
        (status = 200, description = "Paginated list of the caller's events", body = PaginatedOrganizerEventsResponse),
        (status = 400, description = "Unknown status filter or malformed query parameter", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 503, description = "Request timeout or database unavailable", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(
        ("bearer_auth" = [])
    ),
    tag = "events"
)]
pub async fn get_my_events(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiQuery(query): ApiQuery<MyEventsQueryDto>,
) -> Result<Json<PaginatedOrganizerEventsResponse>, AppError> {
    let result = state.event_service.get_my_events(query, &caller).await?;
    Ok(Json(result))
}

/// Create an event for the authenticated organizer.
///
/// Transitional endpoint retained until C1 introduces draft creation with Idempotency-Key.
#[utoipa::path(
    post,
    path = "/api/v1/events",
    request_body = CreateEventRequestDto,
    responses(
        (status = 201, description = "Event created successfully", body = EventConfirmationDto),
        (status = 400, description = "Malformed request, empty name or artist, or a date that is not in the future", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 422, description = "Date without a timezone offset, or a venue that does not exist", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(
        ("bearer_auth" = [])
    ),
    tag = "events"
)]
pub async fn create_event(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiJson(payload): ApiJson<CreateEventRequestDto>,
) -> Result<(StatusCode, Json<EventConfirmationDto>), AppError> {
    let confirmation = state.event_service.create_event(payload, &caller).await?;
    Ok((StatusCode::CREATED, Json(confirmation)))
}

#[utoipa::path(
    patch,
    path = "/api/v1/events/{id}",
    params(
        ("id" = Uuid, Path, description = "Unique event UUID")
    ),
    request_body = UpdateEventRequestDto,
    responses(
        (status = 200, description = "Updated event object", body = EventResponseDto),
        (status = 400, description = "Invalid payload, server-owned field, empty text, or past date", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 404, description = "Event not found, or owned by another organizer", body = ErrorResponseDto),
        (status = 422, description = "Date without a timezone offset, or a target venue that is invalid or does not exist", body = ErrorResponseDto),
        (status = 500, description = "Internal server or persistence error", body = ErrorResponseDto)
    ),
    security(
        ("bearer_auth" = [])
    ),
    tag = "events"
)]
pub async fn update_event(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiPath(id): ApiPath<Uuid>,
    body: Bytes,
) -> Result<Json<EventResponseDto>, AppError> {
    let payload = parse_update_event_payload(&body)?;
    let updated = state
        .event_service
        .update_event(id, payload, &caller)
        .await?;
    Ok(Json(updated))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_events).post(create_event))
        .route("/mine", get(get_my_events))
        .route("/:id", get(get_event_by_id).patch(update_event))
}

/// Compatibility alias routes mounted under `/events`; new routes are added only to `/api/v1/events`.
pub fn legacy_alias_routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_events).post(create_event))
        .route("/:id", get(get_event_by_id).patch(update_event))
}
