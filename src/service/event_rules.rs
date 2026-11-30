//! Authoring rules as pure functions: field limits, show times, the sales window
//! and the scheduling checks (C1, C3, C4; contract, "Field limits"). They return
//! `422` for a rule a value breaks and `400` for a request with nothing to apply.

use chrono::{DateTime, Utc};
use reqwest::Url;
use serde::Serialize;

use crate::core::error::AppError;
use crate::model::dtos::{
    CreateEventRequest, Patch, PatchEventRequest, RequestTime, SalesWindowRequest,
};
use crate::model::event::{self, EventStatus};
use crate::service::request_time::parse_request_time;

pub const NAME_MAX: usize = 200;
pub const ARTIST_MAX: usize = 200;
pub const TOUR_MAX: usize = 200;
pub const SUPPORT_ACTS_MAX: usize = 20;
pub const SUPPORT_ACT_MAX: usize = 200;
pub const DESCRIPTION_MAX: usize = 5000;
pub const POSTER_URL_MAX: usize = 2048;

/// Validated show details of a new event, normalized (trimmed, times in UTC).
/// Its JSON form is the request hash input for `Idempotency-Key` (data model §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShowDetails {
    pub name: String,
    pub artist: Option<String>,
    pub tour: Option<String>,
    pub support_acts: Vec<String>,
    pub event_starts_at: Option<DateTime<Utc>>,
    pub doors_open_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
    pub poster_url: Option<String>,
}

/// Validated changes of a `PATCH`. `None` leaves a column as it is; for nullable
/// columns, `Some(None)` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailsChange {
    pub name: Option<String>,
    pub artist: Option<Option<String>>,
    pub tour: Option<Option<String>>,
    pub support_acts: Option<Vec<String>>,
    pub event_starts_at: Option<Option<DateTime<Utc>>>,
    pub doors_open_at: Option<Option<DateTime<Utc>>>,
    pub description: Option<Option<String>>,
    pub poster_url: Option<Option<String>>,
}

pub use crate::repository::ZoneSummary;

impl From<DetailsChange> for crate::repository::EventUpdate {
    fn from(change: DetailsChange) -> Self {
        crate::repository::EventUpdate {
            name: change.name,
            artist: change.artist,
            tour: change.tour,
            support_acts: change.support_acts,
            event_starts_at: change.event_starts_at,
            doors_open_at: change.doors_open_at,
            description: change.description,
            poster_url: change.poster_url,
            ..Default::default()
        }
    }
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::UnprocessableEntity(message.into())
}

/// Trims `value` and checks it is 1 to `max` characters (Unicode code points, as
/// Postgres counts them).
fn text(field: &str, value: &str, max: usize) -> Result<String, AppError> {
    let trimmed = value.trim();
    let length = trimmed.chars().count();
    if length == 0 || length > max {
        return Err(invalid(format!("{field} must be 1 to {max} characters")));
    }
    Ok(trimmed.to_string())
}

fn support_acts(acts: &[String]) -> Result<Vec<String>, AppError> {
    if acts.len() > SUPPORT_ACTS_MAX {
        return Err(invalid(format!(
            "support_acts must have at most {SUPPORT_ACTS_MAX} entries"
        )));
    }
    acts.iter()
        .map(|act| {
            text("support_acts", act, SUPPORT_ACT_MAX).map_err(|_| {
                invalid(format!(
                    "each of support_acts must be 1 to {SUPPORT_ACT_MAX} characters"
                ))
            })
        })
        .collect()
}

fn poster_url(value: &str) -> Result<String, AppError> {
    let trimmed = value.trim();
    let error = || {
        invalid(format!(
            "poster_url must be an absolute https:// URL of at most {POSTER_URL_MAX} characters"
        ))
    };
    if trimmed.chars().count() > POSTER_URL_MAX {
        return Err(error());
    }
    let url = Url::parse(trimmed).map_err(|_| error())?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(error());
    }
    Ok(trimmed.to_string())
}

fn time(field: &str, value: &RequestTime) -> Result<DateTime<Utc>, AppError> {
    parse_request_time(value, field)
}

fn check_doors(
    doors_open_at: Option<DateTime<Utc>>,
    event_starts_at: Option<DateTime<Utc>>,
) -> Result<(), AppError> {
    match (doors_open_at, event_starts_at) {
        (Some(doors), Some(starts)) if doors > starts => Err(invalid(
            "doors_open_at must not be later than event_starts_at",
        )),
        _ => Ok(()),
    }
}

fn check_show_after_sales(
    event_starts_at: Option<DateTime<Utc>>,
    sale_ends_at: Option<DateTime<Utc>>,
) -> Result<(), AppError> {
    match (event_starts_at, sale_ends_at) {
        (Some(starts), Some(ends)) if starts < ends => Err(invalid(
            "event_starts_at must not be earlier than the end of the sales window",
        )),
        _ => Ok(()),
    }
}

/// Validates the body of `POST /api/v1/events`.
pub fn validate_create(request: &CreateEventRequest) -> Result<ShowDetails, AppError> {
    let name = match &request.name {
        Some(name) => text("name", name, NAME_MAX)?,
        None => return Err(invalid("name is required")),
    };
    let details = ShowDetails {
        name,
        artist: request
            .artist
            .as_deref()
            .map(|v| text("artist", v, ARTIST_MAX))
            .transpose()?,
        tour: request
            .tour
            .as_deref()
            .map(|v| text("tour", v, TOUR_MAX))
            .transpose()?,
        support_acts: request
            .support_acts
            .as_deref()
            .map(support_acts)
            .transpose()?
            .unwrap_or_default(),
        event_starts_at: request
            .event_starts_at
            .as_ref()
            .map(|v| time("event_starts_at", v))
            .transpose()?,
        doors_open_at: request
            .doors_open_at
            .as_ref()
            .map(|v| time("doors_open_at", v))
            .transpose()?,
        description: request
            .description
            .as_deref()
            .map(|v| text("description", v, DESCRIPTION_MAX))
            .transpose()?,
        poster_url: request.poster_url.as_deref().map(poster_url).transpose()?,
    };
    check_doors(details.doors_open_at, details.event_starts_at)?;
    Ok(details)
}

/// A nullable text field of a `PATCH`.
fn patch_text(
    field: &str,
    value: &Patch<String>,
    max: usize,
) -> Result<Option<Option<String>>, AppError> {
    match value {
        Patch::Absent => Ok(None),
        Patch::Null => Ok(Some(None)),
        Patch::Value(value) => text(field, value, max).map(|v| Some(Some(v))),
    }
}

fn patch_time(
    field: &str,
    value: &Patch<RequestTime>,
) -> Result<Option<Option<DateTime<Utc>>>, AppError> {
    match value {
        Patch::Absent => Ok(None),
        Patch::Null => Ok(Some(None)),
        Patch::Value(value) => time(field, value).map(|t| Some(Some(t))),
    }
}

/// The value of a column after a change: the new value if it changes, else the current one.
fn merged<T: Clone>(change: &Option<Option<T>>, current: &Option<T>) -> Option<T> {
    match change {
        Some(value) => value.clone(),
        None => current.clone(),
    }
}

/// Validates the body of `PATCH /api/v1/events/{id}` against the current event.
pub fn validate_patch(
    request: &PatchEventRequest,
    current: &event::Model,
) -> Result<DetailsChange, AppError> {
    let empty = request.name.is_absent()
        && request.artist.is_absent()
        && request.tour.is_absent()
        && request.support_acts.is_absent()
        && request.event_starts_at.is_absent()
        && request.doors_open_at.is_absent()
        && request.description.is_absent()
        && request.poster_url.is_absent();
    if empty {
        return Err(AppError::BadRequest("No fields to update".to_string()));
    }

    let change = DetailsChange {
        name: match &request.name {
            Patch::Absent => None,
            Patch::Null => return Err(invalid("name is required and cannot be cleared")),
            Patch::Value(name) => Some(text("name", name, NAME_MAX)?),
        },
        artist: patch_text("artist", &request.artist, ARTIST_MAX)?,
        tour: patch_text("tour", &request.tour, TOUR_MAX)?,
        support_acts: match &request.support_acts {
            Patch::Absent => None,
            Patch::Null => Some(Vec::new()),
            Patch::Value(acts) => Some(support_acts(acts)?),
        },
        event_starts_at: patch_time("event_starts_at", &request.event_starts_at)?,
        doors_open_at: patch_time("doors_open_at", &request.doors_open_at)?,
        description: patch_text("description", &request.description, DESCRIPTION_MAX)?,
        poster_url: match &request.poster_url {
            Patch::Absent => None,
            Patch::Null => Some(None),
            Patch::Value(url) => Some(Some(poster_url(url)?)),
        },
    };

    if current.status == EventStatus::Scheduled {
        if change.artist == Some(None) {
            return Err(invalid("artist cannot be cleared on a Scheduled event"));
        }
        if change.event_starts_at == Some(None) {
            return Err(invalid(
                "event_starts_at cannot be cleared on a Scheduled event",
            ));
        }
    }

    let event_starts_at = merged(&change.event_starts_at, &current.event_starts_at);
    let doors_open_at = merged(&change.doors_open_at, &current.doors_open_at);
    check_doors(doors_open_at, event_starts_at)?;
    check_show_after_sales(event_starts_at, current.sale_ends_at)?;
    Ok(change)
}

/// Validates `PUT /api/v1/events/{id}/sales-window`:
/// `now < starts_at < ends_at <= event_starts_at`, by the server clock (C3).
pub fn validate_sales_window(
    request: &SalesWindowRequest,
    current: &event::Model,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), AppError> {
    let starts_at = time("starts_at", &request.starts_at)?;
    let ends_at = time("ends_at", &request.ends_at)?;
    let Some(event_starts_at) = current.event_starts_at else {
        return Err(invalid("Set event_starts_at before the sales window"));
    };
    if starts_at <= now {
        return Err(invalid("The sales window must start in the future"));
    }
    if ends_at <= starts_at {
        return Err(invalid("The sales window must end after it starts"));
    }
    if ends_at > event_starts_at {
        return Err(invalid(
            "The sales window must end no later than event_starts_at",
        ));
    }
    Ok((starts_at, ends_at))
}

/// The scheduling checks of C4, in order. Returns the first one that fails.
pub fn check_schedulable(
    event: &event::Model,
    zones: ZoneSummary,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    if event.artist.is_none() {
        return Err(invalid("artist is required to schedule"));
    }
    if event.event_starts_at.is_none() {
        return Err(invalid("event_starts_at is required to schedule"));
    }
    if event.venue_id.is_none() {
        return Err(invalid("a venue is required to schedule"));
    }
    if zones.active == 0 {
        return Err(invalid("the venue has no zones to price"));
    }
    if zones.unpriced > 0 {
        return Err(invalid("every zone needs a price"));
    }
    let Some(sale_starts_at) = event.sale_starts_at else {
        return Err(invalid("a sales window is required to schedule"));
    };
    if sale_starts_at <= now {
        return Err(invalid("the sales window has already opened"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use uuid::Uuid;

    fn message(result: Result<impl std::fmt::Debug, AppError>) -> String {
        match result {
            Err(AppError::UnprocessableEntity(message)) => message,
            other => panic!("expected 422, got {other:?}"),
        }
    }

    fn create(json: &str) -> CreateEventRequest {
        serde_json::from_str(json).unwrap()
    }

    fn patch(json: &str) -> PatchEventRequest {
        serde_json::from_str(json).unwrap()
    }

    fn draft() -> event::Model {
        let now = Utc::now();
        event::Model {
            id: Uuid::new_v4(),
            organizer_id: Uuid::new_v4(),
            venue_id: None,
            venue_map_version: None,
            name: "Show".to_string(),
            artist: None,
            tour: None,
            support_acts: Vec::new(),
            description: None,
            poster_url: None,
            event_starts_at: None,
            doors_open_at: None,
            sale_starts_at: None,
            sale_ends_at: None,
            status: EventStatus::Draft,
            version: 1,
            published_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn schedulable() -> event::Model {
        let now = Utc::now();
        event::Model {
            artist: Some("Band".to_string()),
            event_starts_at: Some(now + Duration::days(30)),
            venue_id: Some(Uuid::new_v4()),
            venue_map_version: Some(1),
            sale_starts_at: Some(now + Duration::days(10)),
            sale_ends_at: Some(now + Duration::days(29)),
            ..draft()
        }
    }

    const PRICED: ZoneSummary = ZoneSummary {
        active: 2,
        unpriced: 0,
    };

    // --- Field limits ---

    #[test]
    fn text_is_trimmed() {
        let details =
            validate_create(&create(r#"{"name": "  Night Show  ", "artist": " Band "}"#)).unwrap();
        assert_eq!(details.name, "Night Show");
        assert_eq!(details.artist.as_deref(), Some("Band"));
    }

    #[test]
    fn missing_or_blank_name_is_422() {
        assert!(message(validate_create(&create("{}"))).contains("name"));
        assert!(message(validate_create(&create(r#"{"name": "   "}"#))).contains("name"));
    }

    #[test]
    fn text_limits_name_the_field() {
        let long = "x".repeat(201);
        let cases = [
            (format!(r#"{{"name": "{long}"}}"#), "name"),
            (format!(r#"{{"name": "ok", "artist": "{long}"}}"#), "artist"),
            (r#"{"name": "ok", "tour": "  "}"#.to_string(), "tour"),
            (
                format!(r#"{{"name": "ok", "description": "{}"}}"#, "d".repeat(5001)),
                "description",
            ),
        ];
        for (body, field) in cases {
            assert!(
                message(validate_create(&create(&body))).contains(field),
                "{field}"
            );
        }
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        let name = "é".repeat(200);
        assert!(validate_create(&create(&format!(r#"{{"name": "{name}"}}"#))).is_ok());
    }

    #[test]
    fn support_acts_limits() {
        let acts: Vec<String> = (0..21).map(|i| format!("\"Act {i}\"")).collect();
        let too_many = format!(r#"{{"name": "ok", "support_acts": [{}]}}"#, acts.join(","));
        assert!(message(validate_create(&create(&too_many))).contains("support_acts"));
        let blank = r#"{"name": "ok", "support_acts": ["One", " "]}"#;
        assert!(message(validate_create(&create(blank))).contains("support_acts"));
        let ok =
            validate_create(&create(r#"{"name": "ok", "support_acts": [" B ", "A"]}"#)).unwrap();
        assert_eq!(ok.support_acts, vec!["B".to_string(), "A".to_string()]);
    }

    #[test]
    fn poster_url_must_be_https_and_absolute() {
        let long = format!("https://cdn.example.com/{}", "p".repeat(2048));
        for url in [
            "http://cdn.example.com/p.jpg",
            "cdn.example.com/p.jpg",
            "https://",
            long.as_str(),
        ] {
            let body = format!(r#"{{"name": "ok", "poster_url": "{url}"}}"#);
            assert!(
                message(validate_create(&create(&body))).contains("poster_url"),
                "{url}"
            );
        }
        let ok = validate_create(&create(
            r#"{"name": "ok", "poster_url": "https://cdn.example.com/p.jpg"}"#,
        ));
        assert!(ok.is_ok());
    }

    // --- Show times ---

    #[test]
    fn time_without_offset_is_422() {
        let body = r#"{"name": "ok", "event_starts_at": "2099-12-01T20:00:00"}"#;
        assert!(message(validate_create(&create(body))).contains("event_starts_at"));
    }

    #[test]
    fn doors_after_the_show_is_422() {
        let body = r#"{"name": "ok", "event_starts_at": "2099-12-01T20:00:00Z", "doors_open_at": "2099-12-01T21:00:00Z"}"#;
        assert!(message(validate_create(&create(body))).contains("doors_open_at"));
    }

    #[test]
    fn show_before_the_end_of_sales_is_422() {
        let current = schedulable();
        let earlier = current.sale_ends_at.unwrap() - Duration::hours(1);
        let body = format!(r#"{{"event_starts_at": "{}"}}"#, earlier.to_rfc3339());
        assert!(message(validate_patch(&patch(&body), &current)).contains("sales window"));
    }

    // --- Partial edits ---

    #[test]
    fn patch_changes_only_what_is_sent() {
        let change =
            validate_patch(&patch(r#"{"artist": "Band", "tour": null}"#), &draft()).unwrap();
        assert_eq!(change.artist, Some(Some("Band".to_string())));
        assert_eq!(change.tour, Some(None));
        assert_eq!(change.name, None);
        assert_eq!(change.description, None);
    }

    #[test]
    fn null_name_is_422() {
        assert!(message(validate_patch(&patch(r#"{"name": null}"#), &draft())).contains("name"));
    }

    #[test]
    fn empty_patch_is_400() {
        let result = validate_patch(&patch("{}"), &draft());
        assert!(matches!(result, Err(AppError::BadRequest(_))), "{result:?}");
    }

    #[test]
    fn scheduled_event_keeps_artist_and_show_start() {
        let mut current = schedulable();
        current.status = EventStatus::Scheduled;
        assert!(
            message(validate_patch(&patch(r#"{"artist": null}"#), &current)).contains("artist")
        );
        assert!(
            message(validate_patch(
                &patch(r#"{"event_starts_at": null}"#),
                &current
            ))
            .contains("event_starts_at")
        );
        // A draft may clear them.
        assert!(validate_patch(&patch(r#"{"artist": null}"#), &schedulable()).is_ok());
    }

    // --- Sales window ---

    fn window(starts: DateTime<Utc>, ends: DateTime<Utc>) -> SalesWindowRequest {
        SalesWindowRequest {
            starts_at: starts.into(),
            ends_at: ends.into(),
        }
    }

    #[test]
    fn valid_window_is_accepted() {
        let now = Utc::now();
        let mut current = draft();
        current.event_starts_at = Some(now + Duration::days(30));
        let (starts, ends) = validate_sales_window(
            &window(now + Duration::days(1), now + Duration::days(29)),
            &current,
            now,
        )
        .unwrap();
        assert!(starts < ends);
    }

    #[test]
    fn window_order_is_enforced() {
        let now = Utc::now();
        let mut current = draft();
        current.event_starts_at = Some(now + Duration::days(30));
        for (starts, ends) in [
            (now - Duration::hours(1), now + Duration::days(2)),
            (now + Duration::days(3), now + Duration::days(2)),
            (now + Duration::days(3), now + Duration::days(3)),
            (now + Duration::days(3), now + Duration::days(31)),
        ] {
            message(validate_sales_window(&window(starts, ends), &current, now));
        }
    }

    #[test]
    fn window_needs_a_show_start() {
        let now = Utc::now();
        let result = validate_sales_window(
            &window(now + Duration::days(1), now + Duration::days(2)),
            &draft(),
            now,
        );
        assert!(message(result).contains("event_starts_at"));
    }

    // --- Scheduling checks ---

    #[test]
    fn complete_event_is_schedulable() {
        assert!(check_schedulable(&schedulable(), PRICED, Utc::now()).is_ok());
    }

    #[test]
    fn each_check_fails_alone_in_order() {
        let now = Utc::now();
        let cases: Vec<(event::Model, ZoneSummary, &str)> = vec![
            (
                event::Model {
                    artist: None,
                    ..schedulable()
                },
                PRICED,
                "artist is required to schedule",
            ),
            (
                event::Model {
                    event_starts_at: None,
                    ..schedulable()
                },
                PRICED,
                "event_starts_at is required to schedule",
            ),
            (
                event::Model {
                    venue_id: None,
                    venue_map_version: None,
                    ..schedulable()
                },
                PRICED,
                "a venue is required to schedule",
            ),
            (
                schedulable(),
                ZoneSummary {
                    active: 0,
                    unpriced: 0,
                },
                "the venue has no zones to price",
            ),
            (
                schedulable(),
                ZoneSummary {
                    active: 2,
                    unpriced: 1,
                },
                "every zone needs a price",
            ),
            (
                event::Model {
                    sale_starts_at: None,
                    sale_ends_at: None,
                    ..schedulable()
                },
                PRICED,
                "a sales window is required to schedule",
            ),
            (
                event::Model {
                    sale_starts_at: Some(now - Duration::minutes(1)),
                    ..schedulable()
                },
                PRICED,
                "the sales window has already opened",
            ),
        ];
        for (event, zones, expected) in cases {
            assert_eq!(message(check_schedulable(&event, zones, now)), expected);
        }
    }

    #[test]
    fn first_failing_check_wins() {
        let event = event::Model {
            artist: None,
            venue_id: None,
            ..schedulable()
        };
        let zones = ZoneSummary {
            active: 0,
            unpriced: 0,
        };
        assert_eq!(
            message(check_schedulable(&event, zones, Utc::now())),
            "artist is required to schedule"
        );
    }
}
