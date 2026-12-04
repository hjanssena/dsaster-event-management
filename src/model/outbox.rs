//! `outbox`: lifecycle messages written in the same transaction as the event
//! change they describe (data model §3, ADR-004). The relay sends them in `id` order.

use sea_orm::entity::prelude::*;

/// Message type of an outbox row.
pub const EVENT_PUBLISHED: &str = "EventPublished";
pub const EVENT_UPDATED: &str = "EventUpdated";

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "outbox")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub event_id: Uuid,
    /// `EventPublished` or `EventUpdated`.
    #[sea_orm(column_name = "type")]
    pub kind: String,
    /// The event's version at commit.
    pub version: i32,
    /// The full message envelope (contract, "Message").
    pub payload: Json,
    pub created_at: DateTimeUtc,
    /// Null until Kafka confirms delivery.
    pub sent_at: Option<DateTimeUtc>,
    /// The W3C trace context of the span that wrote the row, as a JSON object of
    /// headers (`traceparent`, and `tracestate` when present). Null when the row
    /// was written outside a trace (ADR-012).
    pub trace_context: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::event::Entity",
        from = "Column::EventId",
        to = "super::event::Column::Id"
    )]
    Event,
}

impl Related<super::event::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Event.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
