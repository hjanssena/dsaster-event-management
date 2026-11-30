//! Reusable PostgreSQL seed helpers for integration tests (ADR-011).

use chrono::{DateTime, Duration, Utc};
use sea_orm::{ActiveModelTrait, DatabaseConnection, EntityTrait, PaginatorTrait, Set};
use uuid::Uuid;

use eventManagement_api::model::{dtos::DEFAULT_CURRENCY, event, event_pricing_tier};

#[derive(Debug, Clone)]
pub struct ZoneSeed {
    pub venue_zone_id: String,
    pub name: String,
    pub price: Option<i64>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct EventSeed {
    pub id: Uuid,
    pub organizer_id: Uuid,
    pub venue_id: Option<Uuid>,
    pub venue_map_version: Option<i32>,
    pub name: String,
    pub artist: Option<String>,
    pub tour: Option<String>,
    pub support_acts: Vec<String>,
    pub description: Option<String>,
    pub poster_url: Option<String>,
    pub event_starts_at: Option<DateTime<Utc>>,
    pub doors_open_at: Option<DateTime<Utc>>,
    pub sale_starts_at: Option<DateTime<Utc>>,
    pub sale_ends_at: Option<DateTime<Utc>>,
    pub status: String,
    pub version: i32,
    pub published_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub zones: Vec<ZoneSeed>,
}

impl EventSeed {
    pub fn draft(organizer_id: Uuid, name: &str) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            organizer_id,
            venue_id: None,
            venue_map_version: None,
            name: name.to_string(),
            artist: None,
            tour: None,
            support_acts: Vec::new(),
            description: None,
            poster_url: None,
            event_starts_at: None,
            doors_open_at: None,
            sale_starts_at: None,
            sale_ends_at: None,
            status: "Draft".to_string(),
            version: 1,
            published_at: None,
            created_at: now,
            updated_at: now,
            zones: Vec::new(),
        }
    }

    pub fn scheduled_unpublished(
        organizer_id: Uuid,
        venue_id: Uuid,
        name: &str,
        event_starts_at: DateTime<Utc>,
    ) -> Self {
        let now = Utc::now();
        let sale_starts_at = event_starts_at - Duration::days(20);
        let sale_ends_at = event_starts_at - Duration::hours(2);
        Self {
            id: Uuid::new_v4(),
            organizer_id,
            venue_id: Some(venue_id),
            venue_map_version: Some(1),
            name: name.to_string(),
            artist: Some("Headliner".to_string()),
            tour: None,
            support_acts: Vec::new(),
            description: None,
            poster_url: None,
            event_starts_at: Some(event_starts_at),
            doors_open_at: Some(event_starts_at - Duration::hours(2)),
            sale_starts_at: Some(sale_starts_at),
            sale_ends_at: Some(sale_ends_at),
            status: "Scheduled".to_string(),
            version: 2,
            published_at: None,
            created_at: now - Duration::days(1),
            updated_at: now - Duration::hours(1),
            zones: vec![ZoneSeed {
                venue_zone_id: "z-general".to_string(),
                name: "General".to_string(),
                price: Some(50_000),
                deleted_at: None,
                created_at: now,
            }],
        }
    }

    pub fn published(
        organizer_id: Uuid,
        venue_id: Uuid,
        name: &str,
        event_starts_at: DateTime<Utc>,
    ) -> Self {
        let mut seed = Self::scheduled_unpublished(organizer_id, venue_id, name, event_starts_at);
        seed.version = 3;
        seed.published_at = Some(Utc::now() - Duration::hours(1));
        seed
    }

    pub fn with_id(mut self, id: Uuid) -> Self {
        self.id = id;
        self
    }

    pub fn with_artist(mut self, artist: Option<&str>) -> Self {
        self.artist = artist.map(str::to_string);
        self
    }

    pub fn with_tour(mut self, tour: Option<&str>) -> Self {
        self.tour = tour.map(str::to_string);
        self
    }

    pub fn with_support_acts(mut self, acts: &[&str]) -> Self {
        self.support_acts = acts.iter().map(|act| (*act).to_string()).collect();
        self
    }

    pub fn with_description(mut self, description: Option<&str>) -> Self {
        self.description = description.map(str::to_string);
        self
    }

    pub fn with_poster_url(mut self, poster_url: Option<&str>) -> Self {
        self.poster_url = poster_url.map(str::to_string);
        self
    }

    pub fn with_venue(mut self, venue_id: Uuid, venue_map_version: i32) -> Self {
        self.venue_id = Some(venue_id);
        self.venue_map_version = Some(venue_map_version);
        self
    }

    pub fn with_event_starts_at(mut self, starts_at: DateTime<Utc>) -> Self {
        self.event_starts_at = Some(starts_at);
        self
    }

    pub fn with_doors_open_at(mut self, doors_open_at: Option<DateTime<Utc>>) -> Self {
        self.doors_open_at = doors_open_at;
        self
    }

    pub fn with_sales_window(mut self, starts_at: DateTime<Utc>, ends_at: DateTime<Utc>) -> Self {
        self.sale_starts_at = Some(starts_at);
        self.sale_ends_at = Some(ends_at);
        self
    }

    pub fn with_version(mut self, version: i32) -> Self {
        self.version = version;
        self
    }

    pub fn with_timestamps(mut self, created_at: DateTime<Utc>, updated_at: DateTime<Utc>) -> Self {
        self.created_at = created_at;
        self.updated_at = updated_at;
        self
    }

    pub fn clear_zones(mut self) -> Self {
        self.zones.clear();
        self
    }

    pub fn with_zone(mut self, venue_zone_id: &str, name: &str, price: Option<i64>) -> Self {
        let offset = self.zones.len() as i64;
        self.zones.push(ZoneSeed {
            venue_zone_id: venue_zone_id.to_string(),
            name: name.to_string(),
            price,
            deleted_at: None,
            created_at: self.created_at + Duration::seconds(offset),
        });
        self
    }

    pub fn with_deleted_zone(
        mut self,
        venue_zone_id: &str,
        name: &str,
        price: Option<i64>,
    ) -> Self {
        let offset = self.zones.len() as i64;
        self.zones.push(ZoneSeed {
            venue_zone_id: venue_zone_id.to_string(),
            name: name.to_string(),
            price,
            deleted_at: Some(Utc::now() - Duration::minutes(10)),
            created_at: self.created_at + Duration::seconds(offset),
        });
        self
    }

    pub async fn insert(self, db: &DatabaseConnection) -> Uuid {
        let event_id = self.id;
        event::ActiveModel {
            id: Set(event_id),
            organizer_id: Set(self.organizer_id),
            venue_id: Set(self.venue_id),
            venue_map_version: Set(self.venue_map_version),
            name: Set(self.name),
            artist: Set(self.artist),
            tour: Set(self.tour),
            support_acts: Set(self.support_acts),
            description: Set(self.description),
            poster_url: Set(self.poster_url),
            event_starts_at: Set(self.event_starts_at),
            doors_open_at: Set(self.doors_open_at),
            sale_starts_at: Set(self.sale_starts_at),
            sale_ends_at: Set(self.sale_ends_at),
            status: Set(self.status),
            version: Set(self.version),
            published_at: Set(self.published_at),
            created_at: Set(self.created_at),
            updated_at: Set(self.updated_at),
        }
        .insert(db)
        .await
        .expect("seed event insert failed");

        for zone in self.zones {
            event_pricing_tier::ActiveModel {
                id: Set(Uuid::new_v4()),
                event_id: Set(event_id),
                venue_zone_id: Set(zone.venue_zone_id),
                name: Set(zone.name),
                price: Set(zone.price),
                currency: Set(DEFAULT_CURRENCY.to_string()),
                deleted_at: Set(zone.deleted_at),
                created_at: Set(zone.created_at),
                updated_at: Set(zone.created_at),
            }
            .insert(db)
            .await
            .expect("seed zone insert failed");
        }

        event_id
    }
}

pub async fn count_events(db: &DatabaseConnection) -> u64 {
    event::Entity::find()
        .count(db)
        .await
        .expect("count events failed")
}
