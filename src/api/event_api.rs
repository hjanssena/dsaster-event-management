//! Event read endpoints (contract, "Public endpoints" and `GET /api/v1/events/mine`).

use axum::{Json, Router, extract::State, routing::get};
use uuid::Uuid;

use crate::AppState;
use crate::api::auth::{Authenticated, MaybeAuthenticated};
use crate::api::extract::{ApiPath, ApiQuery};
use crate::core::error::AppError;
#[allow(unused_imports)]
use crate::core::error::ErrorResponseDto;
use crate::model::dtos::{
    EventDto, MyEventsQuery, PaginatedEventSummaryResponse, PaginatedMyEventSummaryResponse,
    PublicEventsQuery,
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

/// Event routes, mounted under `/api/v1/events` and the `/events` alias.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_events))
        .route("/mine", get(get_my_events))
        .route("/:id", get(get_event_by_id))
}
