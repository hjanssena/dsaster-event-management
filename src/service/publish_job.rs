//! The scheduled publish job (C6, ADR-003): publishes events at their visibility
//! moment, `sale_starts_at - EVENT_VISIBILITY_LEAD_DAYS`, and purges expired
//! `Idempotency-Key` records (ADR-008).

use std::time::Duration;

use tokio::task::JoinHandle;
use tracing::field::Empty;
use tracing::{Instrument, error, info, info_span};

use crate::config::{IdempotencyConfig, PublishJobConfig};
use crate::core::error::AppError;
use crate::metrics::PublishMetrics;
use crate::repository::PropagationRepository;

/// Publishes due events, one transaction each, until none is due or `batch_size`
/// were published. Returns how many were published.
pub async fn drain(
    repo: &PropagationRepository,
    visibility_lead_days: u32,
    batch_size: u32,
) -> Result<u32, AppError> {
    drain_with_metrics(
        repo,
        visibility_lead_days,
        batch_size,
        &PublishMetrics::noop(),
    )
    .await
}

/// Like [`drain`], also incrementing `publish_job.events.published` for each
/// published event (ADR-012).
pub async fn drain_with_metrics(
    repo: &PropagationRepository,
    visibility_lead_days: u32,
    batch_size: u32,
    metrics: &PublishMetrics,
) -> Result<u32, AppError> {
    let mut published = 0;
    while published < batch_size {
        match repo.publish_next_due(visibility_lead_days).await? {
            Some(id) => {
                info!("Published event {id} at its visibility moment");
                metrics.record_published(1);
                published += 1;
            }
            None => break,
        }
    }
    Ok(published)
}

/// Whole hours of `IDEMPOTENCY_KEY_TTL_HOURS`.
fn ttl_hours(idempotency: &IdempotencyConfig) -> i32 {
    i32::try_from(idempotency.key_ttl.as_secs() / 3600).unwrap_or(i32::MAX)
}

/// Runs the job until the process ends: purge, publish a batch, and start again at
/// once when the batch was full, otherwise after `EVENT_PUBLISH_JOB_INTERVAL_SECONDS`.
pub fn spawn(
    repo: PropagationRepository,
    job: PublishJobConfig,
    idempotency: IdempotencyConfig,
    metrics: PublishMetrics,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let wait = match run_once_with_metrics(&repo, &job, &idempotency, &metrics).await {
                Ok(published) if published >= job.batch_size => Duration::ZERO,
                Ok(_) => job.interval,
                Err(err) => {
                    error!("Publish job run failed: {err}");
                    job.interval
                }
            };
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
    })
}

/// One run: purge expired keys, then publish up to one batch. The run is the root
/// span of a new trace, which the outbox rows it writes carry (ADR-012).
pub async fn run_once(
    repo: &PropagationRepository,
    job: &PublishJobConfig,
    idempotency: &IdempotencyConfig,
) -> Result<u32, AppError> {
    run_once_with_metrics(repo, job, idempotency, &PublishMetrics::noop()).await
}

/// Like [`run_once`], also incrementing `publish_job.events.published` for each
/// published event (ADR-012).
pub async fn run_once_with_metrics(
    repo: &PropagationRepository,
    job: &PublishJobConfig,
    idempotency: &IdempotencyConfig,
    metrics: &PublishMetrics,
) -> Result<u32, AppError> {
    let span = info_span!(
        parent: None,
        "publish job",
        otel.name = "publish job",
        purged = Empty,
        published = Empty,
        otel.status_code = Empty,
    );
    let run = async {
        let span = tracing::Span::current();
        let purged = repo.purge_expired_keys(ttl_hours(idempotency)).await?;
        span.record("purged", i64::try_from(purged).unwrap_or(i64::MAX));
        if purged > 0 {
            info!("Purged {purged} expired Idempotency-Key records");
        }
        let published =
            drain_with_metrics(repo, job.visibility_lead_days, job.batch_size, metrics).await?;
        span.record("published", i64::from(published));
        Ok(published)
    };
    let result = run.instrument(span.clone()).await;
    if result.is_err() {
        span.record("otel.status_code", "error");
    }
    result
}
