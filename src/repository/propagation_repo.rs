//! Data access of the background propagation work: the scheduled publish job
//! (ADR-003), the purge of expired `Idempotency-Key` records (ADR-008), and the
//! outbox relay under its advisory lock (ADR-009).

use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult,
    QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait, sea_query::Expr,
};
use uuid::Uuid;

use crate::core::error::AppError;
use crate::metrics::DbMetrics;
use crate::model::{event, outbox};
use crate::repository::event_repo::{active_zones, write_outbox};
use crate::service::event_publisher::EventPublisher;
use crate::service::outbox_relay::{Sent, send_rows};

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

/// Snapshot of propagation health read by one SQL query on each metric export (ADR-012).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PropagationHealth {
    /// Rows in `outbox` with `sent_at IS NULL`.
    pub outbox_unsent: u64,
    /// Age in seconds of the oldest unsent outbox row (`0.0` when none are unsent).
    pub outbox_oldest_unsent_age_seconds: f64,
    /// `Scheduled` events past their visibility moment and not yet published.
    pub publish_job_due: u64,
}

/// The publish job's and the relay's queries on the service's database.
#[derive(Clone)]
pub struct PropagationRepository {
    db: DatabaseConnection,
    metrics: DbMetrics,
}

impl PropagationRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self::with_metrics(db, DbMetrics::noop())
    }

    /// Like [`PropagationRepository::new`], counting pool acquire timeouts via
    /// `metrics` (ADR-012).
    pub fn with_metrics(db: DatabaseConnection, metrics: DbMetrics) -> Self {
        Self { db, metrics }
    }

    /// The underlying database connection pool, used by metrics to read
    /// `sqlx::PgPool` connection counts without running a SQL query (ADR-012).
    pub fn connection(&self) -> &DatabaseConnection {
        &self.db
    }

    fn observe_db<T>(&self, result: Result<T, AppError>) -> Result<T, AppError> {
        if let Err(err) = &result
            && err.is_pool_acquire_timeout()
        {
            self.metrics.record_acquire_timeout();
        }
        result
    }

    /// Publishes one `Scheduled` event whose visibility moment has passed, in its
    /// own transaction with its `EventPublished` outbox row, and returns its id.
    /// `None` when no event is due. Concurrent callers skip each other's rows.
    pub async fn publish_next_due(
        &self,
        visibility_lead_days: u32,
    ) -> Result<Option<Uuid>, AppError> {
        self.observe_db(self.publish_next_due_inner(visibility_lead_days).await)
    }

    async fn publish_next_due_inner(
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
            .await
            .map_err(AppError::from);
        self.observe_db(result).map(|r| r.rows_affected())
    }

    /// One relay run in one transaction (ADR-009): take the relay lock or do
    /// nothing; send up to `batch_size` unsent rows in `id` order, stopping at the
    /// first failure; mark the acknowledged rows sent; commit.
    pub async fn relay_batch(
        &self,
        batch_size: u32,
        publisher: &dyn EventPublisher,
    ) -> Result<RelayRun, AppError> {
        self.observe_db(self.relay_batch_inner(batch_size, publisher).await)
    }

    async fn relay_batch_inner(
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
        if rows.is_empty() {
            // An idle run: no span (ADR-012).
            txn.commit().await?;
            return Ok(run);
        }
        let Sent {
            acknowledged,
            failed,
        } = send_rows(publisher, &rows).await?;
        run.failed = failed;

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

    /// Reads the three propagation health gauges in a single SQL query (ADR-012).
    pub async fn health_snapshot(
        &self,
        visibility_lead_days: u32,
    ) -> Result<PropagationHealth, AppError> {
        self.observe_db(self.health_snapshot_inner(visibility_lead_days).await)
    }

    async fn health_snapshot_inner(
        &self,
        visibility_lead_days: u32,
    ) -> Result<PropagationHealth, AppError> {
        let lead_days = i32::try_from(visibility_lead_days).unwrap_or(i32::MAX);
        let row = self
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT \
                     (SELECT COUNT(*) FROM outbox WHERE sent_at IS NULL) AS outbox_unsent, \
                     (SELECT COALESCE(GREATEST(EXTRACT(EPOCH FROM (now() - MIN(created_at))), 0), 0)::double precision \
                      FROM outbox WHERE sent_at IS NULL) AS outbox_oldest_unsent_age, \
                     (SELECT COUNT(*) FROM events \
                      WHERE status = 'Scheduled' AND published_at IS NULL \
                        AND sale_starts_at <= now() + make_interval(hours => 24 * $1)) AS publish_job_due",
                [lead_days.into()],
            ))
            .await?
            .ok_or_else(|| {
                AppError::InternalServerError(
                    "propagation health query returned no rows".to_string(),
                )
            })?;

        let outbox_unsent: i64 = row.try_get("", "outbox_unsent")?;
        let outbox_oldest_unsent_age_seconds: f64 = row.try_get("", "outbox_oldest_unsent_age")?;
        let publish_job_due: i64 = row.try_get("", "publish_job_due")?;

        Ok(PropagationHealth {
            outbox_unsent: u64::try_from(outbox_unsent.max(0)).unwrap_or(0),
            outbox_oldest_unsent_age_seconds: outbox_oldest_unsent_age_seconds.max(0.0),
            publish_job_due: u64::try_from(publish_job_due.max(0)).unwrap_or(0),
        })
    }
}
