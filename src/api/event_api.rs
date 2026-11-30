//! Event read endpoints (contract, "Public endpoints" and `GET /api/v1/events/mine`).

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, put},
};
use uuid::Uuid;

use crate::AppState;
use crate::api::auth::{Authenticated, MaybeAuthenticated};
use crate::api::extract::{ApiJson, ApiPath, ApiQuery, IdempotencyKey};
use crate::core::error::AppError;
#[allow(unused_imports)]
use crate::core::error::ErrorResponseDto;
use crate::model::dtos::{
    CreateEventRequest, EventDto, MyEventsQuery, PaginatedEventSummaryResponse,
    PaginatedMyEventSummaryResponse, PatchEventRequest, PublicEventsQuery, SalesWindowRequest,
    SetVenueRequest,
};

/// Get one event.
///
/// A published event is returned to anyone. An unpublished event (a draft, or scheduled
/// before it is public) is returned only to its owner: send the owner's organizer token.
/// Everyone else, including a caller with a missing or invalid token, gets 404.
#[utoipa::path(
    get,
    path = "/api/v1/events/{id}",
    params(
        ("id" = Uuid, Path, description = "Event UUID")
    ),
    responses(
        (status = 200, description = "The event object", body = EventDto),
        (status = 400, description = "Malformed event UUID", body = ErrorResponseDto),
        (status = 404, description = "No such event, or not visible to the caller", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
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
) -> Result<Json<EventDto>, AppError> {
    let event = state.event_service.get_event(id, caller.as_ref()).await?;
    Ok(Json(event))
}

/// List upcoming published events.
///
/// No token required. Returns published events whose show has not started, soonest
/// first. Filters are combined.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    params(PublicEventsQuery),
    responses(
        (status = 200, description = "A page of published upcoming events", body = PaginatedEventSummaryResponse),
        (status = 400, description = "Malformed query value, such as a non-numeric page or a bad UUID", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    tag = "events"
)]
pub async fn get_events(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<PublicEventsQuery>,
) -> Result<Json<PaginatedEventSummaryResponse>, AppError> {
    Ok(Json(state.event_service.list_events(query).await?))
}

/// List your own events.
///
/// Requires an organizer token. Returns the caller's events in any state, most recently
/// updated first.
#[utoipa::path(
    get,
    path = "/api/v1/events/mine",
    params(MyEventsQuery),
    responses(
        (status = 200, description = "A page of the caller's events", body = PaginatedMyEventSummaryResponse),
        (status = 400, description = "Malformed query value, or a status other than Draft or Scheduled", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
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
    ApiQuery(query): ApiQuery<MyEventsQuery>,
) -> Result<Json<PaginatedMyEventSummaryResponse>, AppError> {
    Ok(Json(
        state.event_service.list_my_events(&caller, query).await?,
    ))
}

/// Create a draft.
///
/// Requires an organizer token and an `Idempotency-Key` header with a UUID you
/// create for this event form. Only `name` is required. Repeating the request with
/// the same key and body returns the first response instead of a second draft.
#[utoipa::path(
    post,
    path = "/api/v1/events",
    request_body = CreateEventRequest,
    params(
        ("Idempotency-Key" = Uuid, Header, description = "UUID created by the client for this event form; reuse it on every retry")
    ),
    responses(
        (status = 201, description = "The new draft, or the first response of a repeat with the same key", body = EventDto),
        (status = 400, description = "Missing or malformed Idempotency-Key, malformed JSON, or a server-owned or unknown field", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 422, description = "A field breaks its limit, a time has no offset, doors open after the show, or the key was used with a different request", body = ErrorResponseDto),
        (status = 503, description = "Timed out, including waiting for a repeat of this key; see Retry-After", body = ErrorResponseDto),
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
    IdempotencyKey(key): IdempotencyKey,
    ApiJson(request): ApiJson<CreateEventRequest>,
) -> Result<Response, AppError> {
    let created = state
        .event_service
        .create_event(&caller, key, request)
        .await?;
    let status = StatusCode::from_u16(created.status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(created.body)).into_response())
}

/// Edit show details.
///
/// Requires the owner's organizer token. Fields left out stay as they are; `null`
/// clears an optional field. Locked with 409 once a scheduled event's sales open.
#[utoipa::path(
    patch,
    path = "/api/v1/events/{id}",
    params(("id" = Uuid, Path, description = "Event UUID")),
    request_body = PatchEventRequest,
    responses(
        (status = 200, description = "The event after the edit, with its new version", body = EventDto),
        (status = 400, description = "Malformed JSON or UUID, an empty body, or a server-owned or unknown field", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 404, description = "No such event, or owned by another organizer", body = ErrorResponseDto),
        (status = 409, description = "Event locked: it is scheduled and its sales have opened", body = ErrorResponseDto),
        (status = 422, description = "A field breaks its limit, a time has no offset, doors open after the show, the show starts before sales end, or a scheduled event loses its artist or show start", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(("bearer_auth" = [])),
    tag = "events"
)]
pub async fn patch_event(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<PatchEventRequest>,
) -> Result<Json<EventDto>, AppError> {
    Ok(Json(
        state
            .event_service
            .patch_event(&caller, id, request)
            .await?,
    ))
}

/// Set the sales window.
///
/// Requires the owner's organizer token. Both times are required and must satisfy
/// now < starts_at < ends_at <= event_starts_at, by the server clock.
#[utoipa::path(
    put,
    path = "/api/v1/events/{id}/sales-window",
    params(("id" = Uuid, Path, description = "Event UUID")),
    request_body = SalesWindowRequest,
    responses(
        (status = 200, description = "The event with its new sales window and version", body = EventDto),
        (status = 400, description = "Malformed JSON or UUID, a missing time, or an unknown field", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 404, description = "No such event, or owned by another organizer", body = ErrorResponseDto),
        (status = 409, description = "Event locked: it is scheduled and its sales have opened", body = ErrorResponseDto),
        (status = 422, description = "The window breaks now < starts_at < ends_at <= event_starts_at, a time has no offset, or the event has no event_starts_at", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(("bearer_auth" = [])),
    tag = "events"
)]
pub async fn set_sales_window(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<SalesWindowRequest>,
) -> Result<Json<EventDto>, AppError> {
    Ok(Json(
        state
            .event_service
            .set_sales_window(&caller, id, request)
            .await?,
    ))
}

/// Schedule an event.
///
/// Requires the owner's organizer token. Moves a draft to Scheduled when it has an
/// artist, a show start, a venue with every zone priced, and a sales window that has
/// not opened; otherwise 422 names the first failing check. If the sales window
/// opens within EVENT_VISIBILITY_LEAD_DAYS, the event is published at once. An
/// event that is already Scheduled is returned unchanged until its sales open.
#[utoipa::path(
    post,
    path = "/api/v1/events/{id}/schedule",
    params(("id" = Uuid, Path, description = "Event UUID")),
    responses(
        (status = 200, description = "The scheduled event, published if its visibility moment has passed", body = EventDto),
        (status = 400, description = "Malformed event UUID", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 404, description = "No such event, or owned by another organizer", body = ErrorResponseDto),
        (status = 409, description = "Already scheduled and its sales have opened", body = ErrorResponseDto),
        (status = 422, description = "A scheduling check failed; the error names the first one", body = ErrorResponseDto),
        (status = 503, description = "Request timed out or the database is unavailable; see Retry-After", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(("bearer_auth" = [])),
    tag = "events"
)]
pub async fn schedule_event(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<EventDto>, AppError> {
    Ok(Json(state.event_service.schedule_event(&caller, id).await?))
}

/// Save the venue and price its zones.
///
/// Requires the owner's organizer token. Every save reads the venue's latest seat
/// map from Venue Service again and records its version. On the same venue, a zone
/// left out keeps its price and a zone removed from the map is dropped; on a new
/// venue, the previous prices are replaced. Zone names come from the map.
#[utoipa::path(
    put,
    path = "/api/v1/events/{id}/venue",
    params(("id" = Uuid, Path, description = "Event UUID")),
    request_body = SetVenueRequest,
    responses(
        (status = 200, description = "The event with its venue, map version and zones, and its new version", body = EventDto),
        (status = 400, description = "Malformed JSON or UUID, a missing price, or an unknown field such as a zone name", body = ErrorResponseDto),
        (status = 401, description = "Missing bearer token, or a token that is not a valid, unexpired HS256 Auth Service token", body = ErrorResponseDto),
        (status = 403, description = "The token's role is not ORGANIZER", body = ErrorResponseDto),
        (status = 404, description = "No such event, or owned by another organizer", body = ErrorResponseDto),
        (status = 409, description = "Event locked: it is scheduled and its sales have opened", body = ErrorResponseDto),
        (status = 422, description = "A price not greater than 0, an unknown venue, a venue without a seat map, a zone not in the map, or a scheduled event left with an unpriced zone", body = ErrorResponseDto),
        (status = 503, description = "Venue Service or the database is unavailable, or the request timed out; see Retry-After", body = ErrorResponseDto),
        (status = 500, description = "Internal server error", body = ErrorResponseDto)
    ),
    security(("bearer_auth" = [])),
    tag = "events"
)]
pub async fn set_venue(
    State(state): State<AppState>,
    Authenticated(caller): Authenticated,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<SetVenueRequest>,
) -> Result<Json<EventDto>, AppError> {
    Ok(Json(
        state.event_service.set_venue(&caller, id, request).await?,
    ))
}

/// Event routes, mounted under `/api/v1/events` and the `/events` alias.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_events).post(create_event))
        .route("/mine", get(get_my_events))
        .route("/:id", get(get_event_by_id).patch(patch_event))
        .route("/:id/venue", put(set_venue))
        .route("/:id/sales-window", put(set_sales_window))
        .route("/:id/schedule", axum::routing::post(schedule_event))
}
