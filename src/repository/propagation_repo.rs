//! Data access of the background propagation work: the scheduled publish job
//! (ADR-003), the purge of expired `Idempotency-Key` records (ADR-008), and the
//! outbox relay under its advisory lock (ADR-009).

use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult,
    QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait, sea_query::Expr,
};
use tracing::warn;
use uuid::Uuid;

use crate::core::error::AppError;
use crate::model::{event, outbox};
use crate::repository::event_repo::{active_zones, write_outbox};
use crate::service::event_publisher::EventPublisher;

/// The advisory lock id the outbox relay holds for one run (ADR-009). An
/// identifier, not a limit: "OUTBOX" in ASCII.
pub const RELAY_LOCK_ID: i64 = 0x4f55_5442_4f58;

/// What one relay run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayRun {
    /// Another instance held the relay lock: nothing was read.
    pub locked_out: bool,
    /// Unsent rows read.
    pub read: usize,
    /// Rows Kafka acknowledged and that are now marked sent.
    pub sent: usize,
    /// A row was not acknowledged; the batch stopped there.
    pub failed: bool,
}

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

    /// One relay run in one transaction (ADR-009): take the relay lock or do
    /// nothing; send up to `batch_size` unsent rows in `id` order, stopping at the
    /// first failure; mark the acknowledged rows sent; commit.
    pub async fn relay_batch(
        &self,
        batch_size: u32,
        publisher: &dyn EventPublisher,
    ) -> Result<RelayRun, AppError> {
        let txn = self.db.begin().await?;
        let locked: bool = txn
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pg_try_advisory_xact_lock($1) AS locked",
                [RELAY_LOCK_ID.into()],
            ))
            .await?
            .map(|row| row.try_get("", "locked"))
            .transpose()?
            .unwrap_or(false);
        if !locked {
            txn.rollback().await?;
            return Ok(RelayRun {
                locked_out: true,
                ..RelayRun::default()
            });
        }

        let rows = outbox::Entity::find()
            .filter(outbox::Column::SentAt.is_null())
            .order_by_asc(outbox::Column::Id)
            .limit(u64::from(batch_size))
            .all(&txn)
            .await?;
        let mut run = RelayRun {
            read: rows.len(),
            ..RelayRun::default()
        };
        let mut acknowledged = Vec::with_capacity(rows.len());
        for row in rows {
            let payload = serde_json::to_vec(&row.payload)
                .map_err(|err| AppError::InternalServerError(err.to_string()))?;
            match publisher.publish(&row.event_id.to_string(), &payload).await {
                Ok(()) => acknowledged.push(row.id),
                Err(err) => {
                    warn!(
                        "Outbox row {} (event {}) not sent: {err}",
                        row.id, row.event_id
                    );
                    run.failed = true;
                    break;
                }
            }
        }

        run.sent = acknowledged.len();
        if !acknowledged.is_empty() {
            outbox::Entity::update_many()
                .col_expr(outbox::Column::SentAt, Expr::current_timestamp().into())
                .filter(outbox::Column::Id.is_in(acknowledged))
                .exec(&txn)
                .await?;
        }
        txn.commit().await?;
        Ok(run)
    }
}
