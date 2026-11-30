//! Drops the foreign key from `events.organizer_id` to `partners.id` (ADR-007).
//!
//! Organizers come from Auth Service tokens and are not rows in `partners`, so the
//! key would reject every event they create. The `partners` table itself stays
//! until the schema is replaced by the target data model.

use sea_orm_migration::prelude::*;

use super::m20260101_000001_create_initial_tables::{Events, Partners};

const FK_NAME: &str = "fk_events_organizer_id";

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(&format!(
                "ALTER TABLE events DROP CONSTRAINT IF EXISTS {FK_NAME}"
            ))
            .await
            .map(|_| ())
    }

    /// Restores the key with its original rules. Fails if an event's organizer is
    /// not in `partners`.
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_foreign_key(
                ForeignKey::create()
                    .name(FK_NAME)
                    .from(Events::Table, Events::OrganizerId)
                    .to(Partners::Table, Partners::Id)
                    .on_delete(ForeignKeyAction::Cascade)
                    .on_update(ForeignKeyAction::Cascade)
                    .to_owned(),
            )
            .await
    }
}
