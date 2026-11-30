//! Events and zones written straight to a test database. There are no write
//! endpoints until event authoring exists, and tests also need states no request
//! can reach, such as a show that has already started.

use chrono::{DateTime, Duration, SubsecRound, Utc};
use sea_orm::{ActiveModelTrait, DatabaseConnection};
use uuid::Uuid;

use eventManagement_api::model::event::{self, EventStatus};
use eventManagement_api::model::event_pricing_tier;

/// Now, to the second, so values read back from Postgres (microseconds) compare equal.
pub fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(0)
}

pub fn days(n: i64) -> Duration {
    Duration::days(n)
}

/// A draft with only a name, owned by `organizer_id`.
pub fn draft(organizer_id: Uuid) -> event::Model {
    let now = now();
    event::Model {
        id: Uuid::new_v4(),
        organizer_id,
        venue_id: None,
        venue_map_version: None,
        name: "Draft show".to_string(),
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

/// A complete scheduled event, not yet published: show in 30 days, sales from
/// day 15 to day 29.
pub fn scheduled(organizer_id: Uuid) -> event::Model {
    let now = now();
    event::Model {
        name: "Scheduled show".to_string(),
        artist: Some("Headliner".to_string()),
        venue_id: Some(Uuid::new_v4()),
        venue_map_version: Some(1),
        event_starts_at: Some(now + days(30)),
        sale_starts_at: Some(now + days(15)),
        sale_ends_at: Some(now + days(29)),
        status: EventStatus::Scheduled,
        version: 2,
        ..draft(organizer_id)
    }
}

/// A published event whose show is in `days_ahead` days.
pub fn published(organizer_id: Uuid, days_ahead: i64) -> event::Model {
    let now = now();
    event::Model {
        name: format!("Published show in {days_ahead} days"),
        event_starts_at: Some(now + days(days_ahead)),
        sale_starts_at: Some(now + days(days_ahead) - days(20)),
        sale_ends_at: Some(now + days(days_ahead) - days(1)),
        published_at: Some(now - Duration::hours(1)),
        version: 3,
        ..scheduled(organizer_id)
    }
}

/// A published event whose show started yesterday.
pub fn started(organizer_id: Uuid) -> event::Model {
    let now = now();
    event::Model {
        name: "Started show".to_string(),
        event_starts_at: Some(now - days(1)),
        sale_starts_at: Some(now - days(20)),
        sale_ends_at: Some(now - days(2)),
        published_at: Some(now - days(25)),
        ..published(organizer_id, 1)
    }
}

/// Stores an event exactly as given.
pub async fn insert(conn: &DatabaseConnection, event: event::Model) -> event::Model {
    event::ActiveModel::from(event.clone())
        .reset_all()
        .insert(conn)
        .await
        .expect("inserting a fixture event");
    event
}

/// Stores a zone of `event_id`, soft-deleted when `deleted` is true.
pub async fn zone(
    conn: &DatabaseConnection,
    event_id: Uuid,
    venue_zone_id: &str,
    price: Option<i64>,
    deleted: bool,
) -> event_pricing_tier::Model {
    let now = now();
    let zone = event_pricing_tier::Model {
        id: Uuid::new_v4(),
        event_id,
        venue_zone_id: venue_zone_id.to_string(),
        name: format!("Zone {venue_zone_id}"),
        price,
        currency: "USD".to_string(),
        deleted_at: deleted.then_some(now),
        created_at: now,
        updated_at: now,
    };
    event_pricing_tier::ActiveModel::from(zone.clone())
        .reset_all()
        .insert(conn)
        .await
        .expect("inserting a fixture zone");
    zone
}
