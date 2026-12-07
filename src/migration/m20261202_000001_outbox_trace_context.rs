//! Adds `outbox.trace_context` (ADR-012): the W3C trace context of the request or
//! publish job run that wrote the row, so the relay can continue that trace when it
//! sends the row, however late. Rows already in the table keep `NULL`.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum Outbox {
    Table,
    TraceContext,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Outbox::Table)
                    .add_column(ColumnDef::new(Outbox::TraceContext).text().null())
                    .to_owned(),
            )
            .await
    }

    /// Drops the column; the rows stay.
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Outbox::Table)
                    .drop_column(Outbox::TraceContext)
                    .to_owned(),
            )
            .await
    }
}
