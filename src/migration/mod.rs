pub use sea_orm_migration::prelude::*;

mod m20260101_000001_create_initial_tables;
mod m20260101_000002_seed_dev_partners;
mod m20261129_000001_drop_events_organizer_fk;
mod m20261130_000001_target_event_schema;
mod m20261202_000001_outbox_trace_context;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20260101_000001_create_initial_tables::Migration),
            Box::new(m20260101_000002_seed_dev_partners::Migration),
            Box::new(m20261129_000001_drop_events_organizer_fk::Migration),
            Box::new(m20261130_000001_target_event_schema::Migration),
            Box::new(m20261202_000001_outbox_trace_context::Migration),
        ]
    }
}
