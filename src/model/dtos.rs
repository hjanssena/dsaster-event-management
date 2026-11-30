//! Request and response payloads, following the service contract
//! (docs/event-propagation/contract-event-service.md).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::model::event::{self, EventStatus};
use crate::model::event_pricing_tier;

/// The only currency (ADR-005).
pub const CURRENCY_USD: &str = "USD";

// --- Request time ---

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

// --- Request DTOs ---

/// A field of a `PATCH` body: left out, sent as `null`, or sent with a value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Patch<T> {
    /// Not in the body: the field stays as it is.
    #[default]
    Absent,
    /// `null`: the field is cleared.
    Null,
    /// A new value.
    Value(T),
}

impl<T> Patch<T> {
    pub fn is_absent(&self) -> bool {
        matches!(self, Patch::Absent)
    }
}

/// Used with `#[serde(default)]`: a missing field stays `Absent`, so this only
/// sees fields that are present, and `null` becomes `Null`.
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|value| match value {
            Some(value) => Patch::Value(value),
            None => Patch::Null,
        })
    }
}

/// Body of `POST /api/v1/events`. Only `name` is required; it is checked by the
/// service so a missing name gets `422`. Any other field gets `400`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateEventRequest {
    /// Event name, 1–200 characters. Required.
    #[schema(example = "Summer Night")]
    pub name: Option<String>,
    /// Headliner, 1–200 characters. Required to schedule.
    pub artist: Option<String>,
    /// Tour name, 1–200 characters.
    pub tour: Option<String>,
    /// Opening acts in billing order: at most 20, each 1–200 characters.
    pub support_acts: Option<Vec<String>>,
    /// When the show starts: RFC 3339 with an offset. Required to schedule.
    #[schema(value_type = Option<String>, format = DateTime, example = "2099-07-15T20:00:00-06:00")]
    pub event_starts_at: Option<RequestTime>,
    /// When doors open: RFC 3339 with an offset, not later than `event_starts_at`.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub doors_open_at: Option<RequestTime>,
    /// Free text, at most 5,000 characters.
    pub description: Option<String>,
    /// Absolute `https://` URL, at most 2,048 characters.
    pub poster_url: Option<String>,
}

/// Body of `PATCH /api/v1/events/{id}`. Fields left out stay as they are; `null`
/// clears an optional field. Any other field, including server-owned ones, gets `400`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchEventRequest {
    /// Event name, 1–200 characters. Cannot be cleared.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub name: Patch<String>,
    /// Headliner, 1–200 characters. Cannot be cleared on a `Scheduled` event.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub artist: Patch<String>,
    /// Tour name, 1–200 characters.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub tour: Patch<String>,
    /// Opening acts in billing order: at most 20, each 1–200 characters. `null` clears them.
    #[serde(default)]
    #[schema(value_type = Option<Vec<String>>)]
    pub support_acts: Patch<Vec<String>>,
    /// When the show starts: RFC 3339 with an offset. Cannot be cleared on a `Scheduled` event.
    #[serde(default)]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub event_starts_at: Patch<RequestTime>,
    /// When doors open: RFC 3339 with an offset.
    #[serde(default)]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub doors_open_at: Patch<RequestTime>,
    /// Free text, at most 5,000 characters.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub description: Patch<String>,
    /// Absolute `https://` URL, at most 2,048 characters.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub poster_url: Patch<String>,
}

/// Body of `PUT /api/v1/events/{id}/sales-window`. Both times are required.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SalesWindowRequest {
    /// When sales open: RFC 3339 with an offset, later than now.
    #[schema(value_type = String, format = DateTime, example = "2099-07-01T10:00:00-06:00")]
    pub starts_at: RequestTime,
    /// When sales close: RFC 3339 with an offset, after `starts_at` and not after the show starts.
    #[schema(value_type = String, format = DateTime, example = "2099-07-15T18:00:00-06:00")]
    pub ends_at: RequestTime,
}

/// A zone price in `PUT /api/v1/events/{id}/venue`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ZonePriceRequest {
    /// Zone id in the venue's latest seat map.
    #[schema(example = "z-floor")]
    pub venue_zone_id: String,
    /// Thousandths of a US dollar (`65000` = $65.00), greater than 0.
    #[schema(example = 65000)]
    pub price: i64,
}

/// Body of `PUT /api/v1/events/{id}/venue`. Zone names come from the seat map and
/// cannot be sent.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetVenueRequest {
    /// Venue in Venue Service.
    pub venue_id: Uuid,
    /// Prices for some or all zones. A zone left out keeps its price on the same
    /// venue, or has none on a new venue. A zone listed twice takes its last price.
    pub zones: Vec<ZonePriceRequest>,
}

// --- Query DTOs ---

/// Query of the public list. A `status` parameter is ignored: the public list
/// shows published events only (ADR-007).
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
// Declared explicitly: utoipa cannot infer the location through `ApiQuery` (ADR-010).
#[into_params(parameter_in = Query)]
pub struct PublicEventsQuery {
    /// Page number, starting at 1. Defaults to 1; a value of 0 is treated as 1.
    pub page: Option<u64>,
    /// Events per page. Defaults to `EVENTS_PAGE_SIZE_DEFAULT` (10); clamped to 1 through `EVENTS_PAGE_SIZE_MAX` (100).
    pub per_page: Option<u64>,
    /// Only events at this venue.
    pub venue_id: Option<Uuid>,
    /// Only events by this organizer.
    pub organizer_id: Option<Uuid>,
}

/// Query of the organizer's own list.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MyEventsQuery {
    /// Page number, starting at 1. Defaults to 1; a value of 0 is treated as 1.
    pub page: Option<u64>,
    /// Events per page. Defaults to `EVENTS_PAGE_SIZE_DEFAULT` (10); clamped to 1 through `EVENTS_PAGE_SIZE_MAX` (100).
    pub per_page: Option<u64>,
    /// Only events in this status: `Draft` or `Scheduled`. Any other value gets 400.
    pub status: Option<EventStatus>,
}

// --- Response DTOs ---

/// When tickets are on sale. Both times are UTC.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct SalesWindowDto {
    /// When sales open. Edits are locked from this moment once the event is scheduled (C5).
    pub starts_at: DateTime<Utc>,
    /// When sales close.
    pub ends_at: DateTime<Utc>,
}

impl SalesWindowDto {
    /// The window when both times are set. The database stores them as a pair.
    pub fn from_times(
        starts_at: Option<DateTime<Utc>>,
        ends_at: Option<DateTime<Utc>>,
    ) -> Option<Self> {
        Some(SalesWindowDto {
            starts_at: starts_at?,
            ends_at: ends_at?,
        })
    }
}

/// A priced zone of the event's venue seat map.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ZoneDto {
    /// Zone id in the seat map (`^[A-Za-z0-9_-]{1,64}$`, not a UUID).
    #[schema(example = "z-pit")]
    pub venue_zone_id: String,
    /// Zone name copied from Venue Service when the venue was saved.
    pub name: String,
    /// Thousandths of a US dollar (`65000` = $65.00), greater than 0. Null only on a draft.
    #[schema(example = 65000)]
    pub price: Option<i64>,
}

impl From<event_pricing_tier::Model> for ZoneDto {
    fn from(zone: event_pricing_tier::Model) -> Self {
        ZoneDto {
            venue_zone_id: zone.venue_zone_id,
            name: zone.name,
            price: zone.price,
        }
    }
}

/// The event object, as returned by `GET /api/v1/events/{id}` and carried in Kafka messages.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct EventDto {
    /// Event id.
    pub id: Uuid,
    /// Starts at 1 and increases by 1 with every change (ADR-004).
    pub version: i32,
    /// `Draft` or `Scheduled`.
    pub status: EventStatus,
    /// Organizer that owns the event, taken from the token at creation.
    pub organizer_id: Uuid,
    /// Event name.
    pub name: String,
    /// Headliner. Null only on a draft.
    pub artist: Option<String>,
    /// Tour name.
    pub tour: Option<String>,
    /// Opening acts in billing order. Empty when none.
    pub support_acts: Vec<String>,
    /// When the show starts (UTC). Null only on a draft.
    pub event_starts_at: Option<DateTime<Utc>>,
    /// When doors open (UTC). Not later than `event_starts_at`.
    pub doors_open_at: Option<DateTime<Utc>>,
    /// Free text.
    pub description: Option<String>,
    /// Poster image URL.
    pub poster_url: Option<String>,
    /// Venue in Venue Service. Null only on a draft.
    pub venue_id: Option<Uuid>,
    /// Version of the venue's seat map the zones were taken from. Null only on a draft.
    pub venue_map_version: Option<i32>,
    /// Always `USD`.
    #[schema(example = "USD")]
    pub currency: String,
    /// One per zone of that map version.
    pub zones: Vec<ZoneDto>,
    /// Null only on a draft.
    pub sales_window: Option<SalesWindowDto>,
    /// When the event became public (UTC). Null until published.
    pub published_at: Option<DateTime<Utc>>,
    /// When the record was created (UTC).
    pub created_at: DateTime<Utc>,
    /// When the record was last changed (UTC).
    pub updated_at: DateTime<Utc>,
}

impl EventDto {
    /// The event object from an event and its active zones.
    pub fn from_models(event: event::Model, zones: Vec<event_pricing_tier::Model>) -> Self {
        EventDto {
            id: event.id,
            version: event.version,
            status: event.status,
            organizer_id: event.organizer_id,
            name: event.name,
            artist: event.artist,
            tour: event.tour,
            support_acts: event.support_acts,
            event_starts_at: event.event_starts_at,
            doors_open_at: event.doors_open_at,
            description: event.description,
            poster_url: event.poster_url,
            venue_id: event.venue_id,
            venue_map_version: event.venue_map_version,
            currency: CURRENCY_USD.to_string(),
            zones: zones.into_iter().map(ZoneDto::from).collect(),
            sales_window: SalesWindowDto::from_times(event.sale_starts_at, event.sale_ends_at),
            published_at: event.published_at,
            created_at: event.created_at,
            updated_at: event.updated_at,
        }
    }
}

/// A lifecycle message: the envelope stored in the outbox and sent to
/// `events.lifecycle` (contract, "Message").
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventMessage {
    /// `EventPublished` or `EventUpdated`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Same as the Kafka key and `event.id`.
    pub event_id: Uuid,
    /// Same as `event.version`.
    pub version: i32,
    /// When the change was committed (UTC).
    pub occurred_at: DateTime<Utc>,
    /// The full event at that version.
    pub event: EventDto,
}

impl EventMessage {
    pub fn new(kind: &str, event: EventDto, occurred_at: DateTime<Utc>) -> Self {
        EventMessage {
            kind: kind.to_string(),
            event_id: event.id,
            version: event.version,
            occurred_at,
            event,
        }
    }
}

/// An item of the public list.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct EventSummaryDto {
    /// Event id.
    pub id: Uuid,
    /// Event name.
    pub name: String,
    /// Headliner.
    pub artist: Option<String>,
    /// When the show starts (UTC).
    pub event_starts_at: Option<DateTime<Utc>>,
    /// Venue in Venue Service.
    pub venue_id: Option<Uuid>,
    /// Poster image URL.
    pub poster_url: Option<String>,
    /// Lowest zone price in thousandths of a US dollar. Null when no zone is priced.
    #[schema(example = 30000)]
    pub min_price: Option<i64>,
    /// Always `USD`.
    #[schema(example = "USD")]
    pub currency: String,
    /// When tickets are on sale.
    pub sales_window: Option<SalesWindowDto>,
}

impl EventSummaryDto {
    pub fn from_model(event: event::Model, min_price: Option<i64>) -> Self {
        EventSummaryDto {
            id: event.id,
            name: event.name,
            artist: event.artist,
            event_starts_at: event.event_starts_at,
            venue_id: event.venue_id,
            poster_url: event.poster_url,
            min_price,
            currency: CURRENCY_USD.to_string(),
            sales_window: SalesWindowDto::from_times(event.sale_starts_at, event.sale_ends_at),
        }
    }
}

/// An item of the organizer's own list. Fields not set yet are null.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct MyEventSummaryDto {
    /// Event id.
    pub id: Uuid,
    /// Current version (ADR-004).
    pub version: i32,
    /// `Draft` or `Scheduled`.
    pub status: EventStatus,
    /// Event name.
    pub name: String,
    /// Headliner.
    pub artist: Option<String>,
    /// When the show starts (UTC).
    pub event_starts_at: Option<DateTime<Utc>>,
    /// Venue in Venue Service.
    pub venue_id: Option<Uuid>,
    /// Poster image URL.
    pub poster_url: Option<String>,
    /// When tickets are on sale.
    pub sales_window: Option<SalesWindowDto>,
    /// When the event became public (UTC). Null until published.
    pub published_at: Option<DateTime<Utc>>,
    /// When the event was last changed (UTC).
    pub updated_at: DateTime<Utc>,
}

impl From<event::Model> for MyEventSummaryDto {
    fn from(event: event::Model) -> Self {
        MyEventSummaryDto {
            id: event.id,
            version: event.version,
            status: event.status,
            name: event.name,
            artist: event.artist,
            event_starts_at: event.event_starts_at,
            venue_id: event.venue_id,
            poster_url: event.poster_url,
            sales_window: SalesWindowDto::from_times(event.sale_starts_at, event.sale_ends_at),
            published_at: event.published_at,
            updated_at: event.updated_at,
        }
    }
}

/// A page of a list.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[aliases(
    PaginatedEventSummaryResponse = PaginatedResponseDto<EventSummaryDto>,
    PaginatedMyEventSummaryResponse = PaginatedResponseDto<MyEventSummaryDto>
)]
pub struct PaginatedResponseDto<T> {
    /// Events on the requested page. Empty when none match or the page is beyond the last.
    pub items: Vec<T>,
    /// Effective page number, starting at 1.
    pub page: u64,
    /// Effective page size.
    pub per_page: u64,
    /// Events matching the filters across all pages.
    pub total_items: u64,
    /// Pages for this page size. Zero when no events match.
    pub total_pages: u64,
}

impl<T> PaginatedResponseDto<T> {
    pub fn new(items: Vec<T>, page: u64, per_page: u64, total_items: u64) -> Self {
        PaginatedResponseDto {
            items,
            page,
            per_page,
            total_items,
            total_pages: total_items.div_ceil(per_page),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_tells_absent_null_and_value_apart() {
        let body: PatchEventRequest =
            serde_json::from_str(r#"{"artist": "Band", "tour": null}"#).unwrap();
        assert_eq!(body.artist, Patch::Value("Band".to_string()));
        assert_eq!(body.tour, Patch::Null);
        assert_eq!(body.name, Patch::Absent);
        assert!(body.description.is_absent());
    }

    #[test]
    fn unknown_and_server_owned_fields_are_rejected() {
        for body in [
            r#"{"date": "2099-01-01T00:00:00Z"}"#,
            r#"{"status": "Scheduled"}"#,
            r#"{"organizer_id": "11111111-1111-1111-1111-111111111111"}"#,
            r#"{"version": 2}"#,
        ] {
            let error = serde_json::from_str::<PatchEventRequest>(body).unwrap_err();
            assert!(
                error.to_string().contains("unknown field"),
                "{body}: {error}"
            );
            assert!(
                serde_json::from_str::<CreateEventRequest>(body).is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn sales_window_needs_both_times() {
        assert!(
            serde_json::from_str::<SalesWindowRequest>(r#"{"starts_at": "2099-01-01T00:00:00Z"}"#)
                .is_err()
        );
    }
}
