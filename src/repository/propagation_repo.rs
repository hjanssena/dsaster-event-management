//! Data access of the background propagation work: the scheduled publish job
//! (ADR-003) and the purge of expired `Idempotency-Key` records (ADR-008).

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait,
};
use uuid::Uuid;

use crate::core::error::AppError;
use crate::model::{event, outbox};
use crate::repository::event_repo::{active_zones, write_outbox};

/// The publish job's and the relay's queries on the service's database.
#[derive(Clone)]
pub struct PropagationRepository {
    db: DatabaseConnection,
}

impl PropagationRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// Publishes one `Scheduled` event whose visibility moment has passed, in its
    /// own transaction with its `EventPublished` outbox row, and returns its id.
    /// `None` when no event is due. Concurrent callers skip each other's rows.
    pub async fn publish_next_due(
        &self,
        visibility_lead_days: u32,
    ) -> Result<Option<Uuid>, AppError> {
        let lead_days = i32::try_from(visibility_lead_days).unwrap_or(i32::MAX);
        let txn = self.db.begin().await?;
        let Some(row) = txn
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE events SET published_at = now(), version = version + 1, updated_at = now() \
                 WHERE id = ( \
                     SELECT id FROM events \
                     WHERE status = 'Scheduled' AND published_at IS NULL \
                       AND sale_starts_at <= now() + make_interval(hours => 24 * $1) \
                     ORDER BY sale_starts_at, id \
                     LIMIT 1 \
                     FOR UPDATE SKIP LOCKED \
                 ) \
                 RETURNING *",
                [lead_days.into()],
            ))
            .await?
        else {
            txn.rollback().await?;
            return Ok(None);
        };
        let published = event::Model::from_query_result(&row, "")?;
        let zones = active_zones(&txn, published.id).await?;
        let occurred_at = published.published_at.unwrap_or(published.updated_at);
        write_outbox(
            &txn,
            &published,
            &zones,
            outbox::EVENT_PUBLISHED,
            occurred_at,
        )
        .await?;
        txn.commit().await?;
        Ok(Some(published.id))
    }

    /// Deletes `Idempotency-Key` records older than `ttl_hours` and returns how many.
    pub async fn purge_expired_keys(&self, ttl_hours: i32) -> Result<u64, AppError> {
        let result = self
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM idempotency_keys WHERE created_at < now() - make_interval(hours => $1)",
                [ttl_hours.into()],
            ))
            .await?;
        Ok(result.rows_affected())
    }
}
