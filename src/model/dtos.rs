use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

pub const DEFAULT_CURRENCY: &str = "USD";

/// A time sent by a client, kept as the raw string until the service parses it
/// with `service::request_time::parse_request_time` (ADR-010). Fields of this type
/// carry `#[schema(value_type = String, format = DateTime)]` for OpenAPI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct RequestTime(pub String);

impl From<DateTime<Utc>> for RequestTime {
    fn from(time: DateTime<Utc>) -> Self {
        RequestTime(time.to_rfc3339())
    }
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PublicEventsQueryDto {
    /// Page number, starting at 1. Defaults to 1; a value of 0 is treated as 1.
    pub page: Option<u64>,
    /// Events per page. Defaults to EVENTS_PAGE_SIZE_DEFAULT (10), clamped to 1..=EVENTS_PAGE_SIZE_MAX (100).
    pub per_page: Option<u64>,
    /// Return only published upcoming events hosted at this venue UUID.
    pub venue_id: Option<Uuid>,
    /// Return only published upcoming events owned by this organizer UUID.
    pub organizer_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MyEventsQueryDto {
    /// Page number, starting at 1. Defaults to 1; a value of 0 is treated as 1.
    pub page: Option<u64>,
    /// Events per page. Defaults to EVENTS_PAGE_SIZE_DEFAULT (10), clamped to 1..=EVENTS_PAGE_SIZE_MAX (100).
    pub per_page: Option<u64>,
    /// Optional status filter: Draft or Scheduled. Any other value returns 400.
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct EventZoneDto {
    /// Zone identifier in the venue seat map (`^[A-Za-z0-9_-]{1,64}$`, not a UUID).
    #[schema(example = "z-pit")]
    pub venue_zone_id: String,
    /// Zone name snapshotted from Venue Service when the venue was saved.
    #[schema(example = "Pit")]
    pub name: String,
    /// Price in integer thousandths of a US dollar (`65000` = $65.00), greater than 0. Null only on a draft.
    #[schema(example = 65000)]
    pub price: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct SalesWindowDto {
    /// UTC timestamp when ticket sales open.
    pub starts_at: DateTime<Utc>,
    /// UTC timestamp when ticket sales close.
    pub ends_at: DateTime<Utc>,
}

/// Full event object returned by `GET /api/v1/events/{id}` and lifecycle events.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct EventResponseDto {
    /// Unique event UUID.
    pub id: Uuid,
    /// Monotonically increasing event version, starting at 1.
    pub version: i32,
    /// Event lifecycle status: Draft or Scheduled.
    #[schema(example = "Scheduled")]
    pub status: String,
    /// UUID of the organizer who owns the event.
    pub organizer_id: Uuid,
    /// Display name of the event (1–200 characters).
    pub name: String,
    /// Performing headliner. Null only on a draft.
    pub artist: Option<String>,
    /// Optional tour name.
    pub tour: Option<String>,
    /// Opening acts in billing order. Empty when none.
    pub support_acts: Vec<String>,
    /// Show start time in UTC. Null only on a draft.
    pub event_starts_at: Option<DateTime<Utc>>,
    /// Optional doors open time in UTC, not later than `event_starts_at`.
    pub doors_open_at: Option<DateTime<Utc>>,
    /// Optional free-text event description.
    pub description: Option<String>,
    /// Optional HTTPS poster image URL.
    pub poster_url: Option<String>,
    /// Hosting venue UUID in Venue Service. Null only on a draft.
    pub venue_id: Option<Uuid>,
    /// Version of the venue seat map used to snapshot zones. Null only on a draft.
    pub venue_map_version: Option<i32>,
    /// Currency code for all prices; always USD.
    #[schema(example = "USD")]
    pub currency: String,
    /// Active snapshotted venue zones with optional draft prices in integer USD thousandths.
    pub zones: Vec<EventZoneDto>,
    /// Ticket sales window in UTC. Null only on a draft.
    pub sales_window: Option<SalesWindowDto>,
    /// UTC timestamp when the event became public. Null until published.
    pub published_at: Option<DateTime<Utc>>,
    /// UTC timestamp when the event record was created.
    pub created_at: DateTime<Utc>,
    /// UTC timestamp when the event record was last updated.
    pub updated_at: DateTime<Utc>,
}

/// Public event listing item returned by `GET /api/v1/events`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct PublicEventSummaryDto {
    /// Unique event UUID.
    pub id: Uuid,
    /// Display name of the event.
    pub name: String,
    /// Performing headliner.
    pub artist: String,
    /// Show start time in UTC.
    pub event_starts_at: DateTime<Utc>,
    /// Hosting venue UUID in Venue Service.
    pub venue_id: Uuid,
    /// Optional HTTPS poster image URL.
    pub poster_url: Option<String>,
    /// Lowest active zone price in integer thousandths of USD (`30000` = $30.00).
    #[schema(example = 30000)]
    pub min_price: Option<i64>,
    /// Currency code; always USD.
    #[schema(example = "USD")]
    pub currency: String,
    /// Ticket sales window in UTC.
    pub sales_window: SalesWindowDto,
}

/// Organizer event listing item returned by `GET /api/v1/events/mine`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct OrganizerEventSummaryDto {
    /// Unique event UUID.
    pub id: Uuid,
    /// Current event version.
    pub version: i32,
    /// Current lifecycle status: Draft or Scheduled.
    #[schema(example = "Draft")]
    pub status: String,
    /// Display name of the event.
    pub name: String,
    /// Performing headliner. Null when not set on a draft.
    pub artist: Option<String>,
    /// Show start time in UTC. Null when not set on a draft.
    pub event_starts_at: Option<DateTime<Utc>>,
    /// Hosting venue UUID. Null when not set on a draft.
    pub venue_id: Option<Uuid>,
    /// Optional HTTPS poster image URL.
    pub poster_url: Option<String>,
    /// Ticket sales window in UTC. Null when not set on a draft.
    pub sales_window: Option<SalesWindowDto>,
    /// UTC timestamp when the event became public. Null until published.
    pub published_at: Option<DateTime<Utc>>,
    /// UTC timestamp when the event record was last updated.
    pub updated_at: DateTime<Utc>,
}

/// Generic paginated response envelope.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[aliases(
    PaginatedPublicEventsResponse = PaginatedResponseDto<PublicEventSummaryDto>,
    PaginatedOrganizerEventsResponse = PaginatedResponseDto<OrganizerEventSummaryDto>
)]
pub struct PaginatedResponseDto<T> {
    /// Events matching the filters on the requested page.
    pub items: Vec<T>,
    /// Effective page number, starting at 1.
    pub page: u64,
    /// Effective maximum number of events per page.
    pub per_page: u64,
    /// Total number of events matching the filters across all pages.
    pub total_items: u64,
    /// Total number of pages for the selected page size. Zero when no events match.
    pub total_pages: u64,
}

/// Transitional create payload retained until C1 replaces `POST /api/v1/events`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateEventRequestDto {
    /// Required event name (1–200 non-whitespace characters).
    pub name: String,
    /// Required performing artist or group (1–200 non-whitespace characters).
    pub artist: String,
    /// Required event start date and time in RFC 3339 with a timezone offset.
    #[schema(value_type = String, format = DateTime, example = "2099-07-15T20:00:00Z")]
    pub date: RequestTime,
    /// Required UUID of the hosting venue. `venueId` is also accepted.
    #[serde(alias = "venueId")]
    pub venue_id: Uuid,
    /// Optional event description.
    pub description: Option<String>,
}

/// Transitional creation confirmation retained until C1 replaces `POST /api/v1/events`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct EventConfirmationDto {
    pub id: Uuid,
    pub message: String,
    pub name: String,
    pub artist: String,
    pub date: DateTime<Utc>,
    pub venue_id: Uuid,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// Transitional update payload retained until C1 replaces `PATCH /api/v1/events/{id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateEventRequestDto {
    #[schema(example = "Muse World Tour Updated")]
    pub name: Option<String>,
    #[schema(example = "Muse")]
    pub artist: Option<String>,
    #[schema(value_type = Option<String>, format = DateTime, example = "2099-08-20T20:00:00Z")]
    pub date: Option<RequestTime>,
    #[serde(alias = "venueId")]
    pub venue_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct EventUpdateChanges {
    pub name: Option<String>,
    pub artist: Option<String>,
    pub venue_id: Option<Uuid>,
    pub event_starts_at: Option<DateTime<Utc>>,
}
