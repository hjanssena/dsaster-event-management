//! `idempotency_keys`: one row per organizer and `Idempotency-Key` of
//! `POST /api/v1/events`, written in the draft's transaction (data model §4, ADR-008).

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "idempotency_keys")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub organizer_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub key: Uuid,
    /// SHA-256 hex of the request as parsed.
    pub request_hash: String,
    /// Null only inside the creating transaction.
    pub response_status: Option<i16>,
    /// Null only inside the creating transaction.
    pub response_body: Option<Json>,
    pub created_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
