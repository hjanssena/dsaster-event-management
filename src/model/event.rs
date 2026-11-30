use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "events")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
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
    pub event_starts_at: Option<DateTimeUtc>,
    pub doors_open_at: Option<DateTimeUtc>,
    pub sale_starts_at: Option<DateTimeUtc>,
    pub sale_ends_at: Option<DateTimeUtc>,
    pub status: String,
    pub version: i32,
    pub published_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(has_many = "super::event_pricing_tier::Entity")]
    EventPricingTier,
    #[sea_orm(has_many = "super::outbox::Entity")]
    Outbox,
}

impl Related<super::event_pricing_tier::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::EventPricingTier.def()
    }
}

impl Related<super::outbox::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Outbox.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
