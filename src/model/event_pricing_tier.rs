//! `event_pricing_tiers`: one zone price snapshot per active venue zone
//! (data model §2, ADR-001, ADR-005). Exposed as `zones` in the API.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "event_pricing_tiers")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub event_id: Uuid,
    /// Zone id in the venue's seat map (a string, not a UUID).
    pub venue_zone_id: String,
    /// Zone name snapshotted from Venue Service.
    pub name: String,
    /// Thousandths of a US dollar; null only while the event is a draft.
    pub price: Option<i64>,
    pub currency: String,
    /// Set when the zone left the event (venue changed or zone removed).
    pub deleted_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::event::Entity",
        from = "Column::EventId",
        to = "super::event::Column::Id",
        on_delete = "Cascade"
    )]
    Event,
}

impl Related<super::event::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Event.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
