//! The outbox relay (C6, ADR-004, ADR-008, ADR-009): sends outbox rows to Kafka in
//! order, one instance at a time, backing off while Kafka is unavailable.
//!
//! A run that read rows is the root span `outbox relay`. Each row is sent in a
//! producer span that continues the trace stored with the row and links to the
//! run, and the message carries that span's context as headers. Each send is
//! logged as `kafka send started` and `kafka send finished` (ADR-012).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::TraceContextExt;
use tokio::task::JoinHandle;
use tracing::field::Empty;
use tracing::{Instrument, Span, error, info, info_span, warn};
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::config::OutboxConfig;
use crate::core::error::AppError;
use crate::model::outbox;
use crate::repository::PropagationRepository;
use crate::service::event_publisher::{EventPublisher, OutgoingMessage};
use crate::telemetry;

/// What `send_rows` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sent {
    /// Ids of the rows Kafka acknowledged, in order.
    pub acknowledged: Vec<i64>,
    /// A row was not acknowledged; the rows after it were not tried.
    pub failed: bool,
}

/// Sends `rows` in order inside one `outbox relay` root span, stopping at the
/// first row Kafka does not acknowledge. The caller marks the acknowledged rows.
pub async fn send_rows(
    publisher: &dyn EventPublisher,
    rows: &[outbox::Model],
) -> Result<Sent, AppError> {
    let run = info_span!(
        parent: None,
        "outbox relay",
        otel.name = "outbox relay",
        read = i64::try_from(rows.len()).unwrap_or(i64::MAX),
        sent = Empty,
        otel.status_code = Empty,
    );
    let sent = async {
        let mut sent = Sent::default();
        for row in rows {
            if send_row(publisher, row).await? {
                sent.acknowledged.push(row.id);
            } else {
                sent.failed = true;
                break;
            }
        }
        Ok::<_, AppError>(sent)
    }
    .instrument(run.clone())
    .await?;
    run.record(
        "sent",
        i64::try_from(sent.acknowledged.len()).unwrap_or(i64::MAX),
    );
    if sent.failed {
        run.record("otel.status_code", "error");
    }
    Ok(sent)
}

/// Sends one row in its producer span; `true` when Kafka acknowledged it.
async fn send_row(publisher: &dyn EventPublisher, row: &outbox::Model) -> Result<bool, AppError> {
    let payload = serde_json::to_vec(&row.payload)
        .map_err(|err| AppError::InternalServerError(err.to_string()))?;
    let key = row.event_id.to_string();
    let topic = publisher.topic();
    let span = info_span!(
        "kafka send",
        otel.name = %format!("send {topic}"),
        otel.kind = "producer",
        messaging.system = "kafka",
        messaging.operation.type = "send",
        messaging.destination.name = topic,
        messaging.kafka.message.key = key.as_str(),
        outbox.id = row.id,
        messaging.destination.partition.id = Empty,
        messaging.kafka.offset = Empty,
        "error.type" = Empty,
        otel.status_code = Empty,
    );
    let headers = continue_stored_trace(&span, row);

    async {
        let message = OutgoingMessage {
            key: &key,
            payload: &payload,
            headers,
        };
        let span = Span::current();
        info!(
            topic,
            key = key.as_str(),
            outbox_id = row.id,
            "type" = row.kind.as_str(),
            version = row.version,
            "kafka send started"
        );
        let started = Instant::now();
        let result = publisher.publish(message).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match result {
            Ok(delivery) => {
                span.record(
                    "messaging.destination.partition.id",
                    delivery.partition.to_string(),
                );
                span.record("messaging.kafka.offset", delivery.offset);
                info!(
                    topic,
                    key = key.as_str(),
                    outbox_id = row.id,
                    "type" = row.kind.as_str(),
                    version = row.version,
                    outcome = "acked",
                    partition = delivery.partition,
                    offset = delivery.offset,
                    duration_ms,
                    "kafka send finished"
                );
                Ok(true)
            }
            Err(err) => {
                span.record("error.type", err.code.as_str());
                span.record("otel.status_code", "error");
                warn!(
                    topic,
                    key = key.as_str(),
                    outbox_id = row.id,
                    "type" = row.kind.as_str(),
                    version = row.version,
                    outcome = "failed",
                    error = err.message.as_str(),
                    duration_ms,
                    "kafka send finished"
                );
                Ok(false)
            }
        }
    }
    .instrument(span)
    .await
}

/// Makes the row's stored context the producer span's parent, with a link to the
/// relay run (the current span), and returns the producer span's context as
/// headers. A row without a stored context stays a child of the run and gets no
/// headers, so unrelated rows never share the run's trace downstream.
fn continue_stored_trace(span: &Span, row: &outbox::Model) -> Vec<(String, String)> {
    let Some(stored) = row
        .trace_context
        .as_deref()
        .and_then(|text| serde_json::from_str::<HashMap<String, String>>(text).ok())
    else {
        return Vec::new();
    };
    let parent = telemetry::propagator().extract(&stored);
    if !parent.span().span_context().is_valid() {
        return Vec::new();
    }
    let run = Span::current().context().span().span_context().clone();
    let _ = span.set_parent(parent);
    if run.is_valid() {
        span.add_link(run);
    }

    telemetry::trace_headers(&span.context())
        .into_iter()
        .collect()
}

/// The wait between relay runs: `OUTBOX_RELAY_INTERVAL_MS`, doubled after each
/// failed run up to `OUTBOX_RELAY_MAX_BACKOFF_MS`, and back after a success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    interval: Duration,
    max: Duration,
    current: Duration,
}

impl Backoff {
    pub fn new(interval: Duration, max: Duration) -> Self {
        Self {
            interval,
            max,
            current: interval,
        }
    }

    /// After a failed run: twice the last wait, at most the maximum.
    pub fn failure(&mut self) -> Duration {
        self.current = self.current.saturating_mul(2).min(self.max);
        self.current
    }

    /// After a successful run: the normal interval again.
    pub fn success(&mut self) -> Duration {
        self.current = self.interval;
        self.current
    }
}

/// Runs the relay until the process ends. A full batch is followed by the next run
/// at once; a failure by a growing wait.
pub fn spawn(
    repo: PropagationRepository,
    publisher: Arc<dyn EventPublisher>,
    config: OutboxConfig,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = Backoff::new(config.relay_interval, config.max_backoff);
        loop {
            let wait = match repo
                .relay_batch(config.batch_size, publisher.as_ref())
                .await
            {
                Ok(run) if run.failed => {
                    let wait = backoff.failure();
                    warn!(
                        "Outbox relay stopped after {} of {} rows; next try in {wait:?}",
                        run.sent, run.read
                    );
                    wait
                }
                Ok(run) => {
                    let wait = backoff.success();
                    let full = !run.locked_out && run.read >= config.batch_size as usize;
                    if full { Duration::ZERO } else { wait }
                }
                Err(err) => {
                    let wait = backoff.failure();
                    error!("Outbox relay run failed: {err}; next try in {wait:?}");
                    wait
                }
            };
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_up_to_the_maximum_and_reset_after_success() {
        let mut backoff = Backoff::new(Duration::from_millis(1000), Duration::from_millis(5000));
        let waits: Vec<u128> = (0..4).map(|_| backoff.failure().as_millis()).collect();
        assert_eq!(waits, vec![2000, 4000, 5000, 5000]);
        assert_eq!(backoff.success(), Duration::from_millis(1000));
        assert_eq!(backoff.failure(), Duration::from_millis(2000));
    }
}
