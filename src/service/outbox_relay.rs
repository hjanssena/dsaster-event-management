//! The outbox relay (C6, ADR-004, ADR-008, ADR-009): sends outbox rows to Kafka in
//! order, one instance at a time, backing off while Kafka is unavailable.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;
use tracing::{error, warn};

use crate::config::OutboxConfig;
use crate::repository::PropagationRepository;
use crate::service::event_publisher::EventPublisher;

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
