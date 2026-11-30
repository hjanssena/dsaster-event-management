//! `events`: the aggregate root of an event (data model §1).

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Lifecycle status. Publication is `published_at`, not a status (C6).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, EnumIter, DeriveActiveEnum, Serialize, Deserialize, ToSchema,
)]
#[sea_orm(rs_type = "String", db_type = "String(StringLen::N(20))")]
pub enum EventStatus {
    #[sea_orm(string_value = "Draft")]
    Draft,
    #[sea_orm(string_value = "Scheduled")]
    Scheduled,
}

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "events")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// The JWT `sub` of the organizer that created the event (ADR-007).
    pub organizer_id: Uuid,
    pub venue_id: Option<Uuid>,
    pub venue_map_version: Option<i32>,
    pub name: String,
    pub artist: Option<String>,
    pub tour: Option<String>,
    /// Opening acts in billing order.
    pub support_acts: Vec<String>,
    pub description: Option<String>,
    pub poster_url: Option<String>,
    pub event_starts_at: Option<DateTimeUtc>,
    pub doors_open_at: Option<DateTimeUtc>,
    pub sale_starts_at: Option<DateTimeUtc>,
    pub sale_ends_at: Option<DateTimeUtc>,
    pub status: EventStatus,
    pub version: i32,
    pub published_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(has_many = "super::event_pricing_tier::Entity")]
    EventPricingTier,
}

impl Related<super::event_pricing_tier::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::EventPricingTier.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
