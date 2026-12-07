//! Resiliency for calls to other services (ADR-008): a per-attempt timeout,
//! retries with exponential backoff and full jitter within the incoming request's
//! deadline, and one circuit breaker per service. A dependency that cannot answer
//! becomes `503` with `Retry-After`, never `500`.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::Rng;
use tokio::time::Instant;
use tracing::warn;

use crate::api::middleware::request_deadline;
use crate::config::{BreakerConfig, RetryConfig};
use crate::core::error::AppError;
use crate::metrics::ResilienceMetrics;

/// What one attempt of a call produced.
#[derive(Debug)]
pub enum Outcome<T> {
    /// The answer.
    Success(T),
    /// A final answer that is not a fault of the other service (a 4xx other
    /// than 429): not retried, and not a breaker failure.
    Rejected(AppError),
    /// A fault that retrying will not fix (a 500, an unreadable body): not
    /// retried, but a breaker failure.
    Failure(AppError),
    /// A fault worth retrying: a timeout, a connection error, 429 or 502-504,
    /// with the other service's `Retry-After` when it sent one.
    Transient { retry_after: Option<Duration> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BreakerState {
    Closed { failures: u32 },
    Open { until: Instant },
    HalfOpen { trial_in_flight: bool },
}

/// Numeric code exported as `circuit_breaker.state{dependency}` (ADR-012):
/// `0` closed, `1` half-open, `2` open.
fn state_code(state: BreakerState) -> u64 {
    match state {
        BreakerState::Closed { .. } => 0,
        BreakerState::HalfOpen { .. } => 1,
        BreakerState::Open { until } => {
            if Instant::now() < until {
                2
            } else {
                1
            }
        }
    }
}

/// Retries and a circuit breaker for one service. Shared by every call to it.
pub struct Resilience {
    service: &'static str,
    retry: RetryConfig,
    breaker: BreakerConfig,
    state: Arc<Mutex<BreakerState>>,
    metrics: ResilienceMetrics,
}

/// Whole seconds in `duration`, rounded up, at least 1.
fn ceil_seconds(duration: Duration) -> u64 {
    let seconds = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);
    seconds.max(1)
}

impl Resilience {
    pub fn new(service: &'static str, retry: RetryConfig, breaker: BreakerConfig) -> Self {
        Self::with_metrics(service, retry, breaker, ResilienceMetrics::noop())
    }

    /// Like [`Resilience::new`], registering `circuit_breaker.state` and
    /// counting `resilience.retries` for `service` (ADR-012).
    pub fn with_metrics(
        service: &'static str,
        retry: RetryConfig,
        breaker: BreakerConfig,
        metrics: ResilienceMetrics,
    ) -> Self {
        let state = Arc::new(Mutex::new(BreakerState::Closed { failures: 0 }));
        let weak = Arc::downgrade(&state);
        metrics.register_breaker(service, move || {
            let state = weak.upgrade()?;
            let guard = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Some(state_code(*guard))
        });
        Self {
            service,
            retry,
            breaker,
            state,
            metrics,
        }
    }

    /// Current circuit breaker state code: `0` closed, `1` half-open, `2` open.
    pub fn breaker_state_code(&self) -> u64 {
        state_code(*self.state())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, BreakerState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Lets a call through, or returns the `Retry-After` seconds of an open breaker.
    fn admit(&self) -> Result<(), u64> {
        let mut state = self.state();
        match *state {
            BreakerState::Closed { .. } => Ok(()),
            BreakerState::Open { until } => {
                let now = Instant::now();
                if now < until {
                    Err(ceil_seconds(until - now))
                } else {
                    // The open time is over: this call is the single trial.
                    *state = BreakerState::HalfOpen {
                        trial_in_flight: true,
                    };
                    Ok(())
                }
            }
            BreakerState::HalfOpen {
                trial_in_flight: true,
            } => Err(1),
            BreakerState::HalfOpen {
                trial_in_flight: false,
            } => {
                *state = BreakerState::HalfOpen {
                    trial_in_flight: true,
                };
                Ok(())
            }
        }
    }

    fn record_success(&self) {
        *self.state() = BreakerState::Closed { failures: 0 };
    }

    fn record_failure(&self) {
        let mut state = self.state();
        let open = BreakerState::Open {
            until: Instant::now() + self.breaker.open_duration,
        };
        *state = match *state {
            BreakerState::Closed { failures } => {
                let failures = failures + 1;
                if failures >= self.breaker.failure_threshold {
                    warn!(
                        "{} circuit breaker opened after {failures} failed calls",
                        self.service
                    );
                    open
                } else {
                    BreakerState::Closed { failures }
                }
            }
            BreakerState::HalfOpen { .. } | BreakerState::Open { .. } => {
                warn!(
                    "{} trial call failed; circuit breaker open again",
                    self.service
                );
                open
            }
        };
    }

    /// Longest wait before retry `n` (1 for the first retry):
    /// `RETRY_BASE_DELAY_MS * 2^n`, capped at `RETRY_MAX_DELAY_MS`.
    pub fn backoff_cap(&self, retry: u32) -> Duration {
        let factor = 2u32.saturating_pow(retry);
        self.retry
            .base_delay
            .saturating_mul(factor)
            .min(self.retry.max_delay)
    }

    /// A random wait between 0 and `backoff_cap(retry)` (full jitter).
    pub fn jitter(&self, retry: u32) -> Duration {
        let cap = u64::try_from(self.backoff_cap(retry).as_millis()).unwrap_or(u64::MAX);
        Duration::from_millis(rand::thread_rng().gen_range(0..=cap))
    }

    fn unavailable(&self, retry_after: Option<u64>) -> AppError {
        AppError::ServiceUnavailable {
            message: format!("{} is unavailable, try again later", self.service),
            retry_after,
        }
    }

    /// Runs `attempt` until it succeeds, it gives a final answer, attempts run out,
    /// or the next attempt could not finish before the request's deadline. Each
    /// attempt gets its timeout: `attempt_timeout`, or less when the deadline is near.
    pub async fn call<T, F, Fut>(
        &self,
        attempt_timeout: Duration,
        mut attempt: F,
    ) -> Result<T, AppError>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Outcome<T>>,
    {
        if let Err(retry_after) = self.admit() {
            return Err(self.unavailable(Some(retry_after)));
        }

        let deadline = request_deadline();
        let max_attempts = self.retry.max_attempts.max(1);
        for number in 1..=max_attempts {
            let timeout = match deadline {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    attempt_timeout.min(left)
                }
                None => attempt_timeout,
            };

            if number > 1 {
                self.metrics.record_retry(self.service);
            }

            match attempt(timeout).await {
                Outcome::Success(value) => {
                    self.record_success();
                    return Ok(value);
                }
                Outcome::Rejected(error) => {
                    // The service answered: it is up.
                    self.record_success();
                    return Err(error);
                }
                Outcome::Failure(error) => {
                    self.record_failure();
                    return Err(error);
                }
                Outcome::Transient { retry_after } => {
                    if number == max_attempts {
                        break;
                    }
                    let wait = self.jitter(number).max(retry_after.unwrap_or_default());
                    if let Some(deadline) = deadline
                        && Instant::now() + wait + attempt_timeout > deadline
                    {
                        warn!("{}: no time left for another attempt", self.service);
                        break;
                    }
                    tokio::time::sleep(wait).await;
                }
            }
        }

        warn!("{} did not answer after retries", self.service);
        self.record_failure();
        Err(self.unavailable(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::api::middleware::with_deadline;

    fn resilience(max_attempts: u32, threshold: u32, open_ms: u64) -> Resilience {
        Resilience::new(
            "test-service",
            RetryConfig {
                max_attempts,
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(5),
            },
            BreakerConfig {
                failure_threshold: threshold,
                open_duration: Duration::from_millis(open_ms),
            },
        )
    }

    const TIMEOUT: Duration = Duration::from_millis(200);

    /// Runs one call whose attempts answer `outcomes` in order (the last repeats),
    /// and returns the result and the number of attempts.
    async fn run(
        resilience: &Resilience,
        outcomes: Vec<fn() -> Outcome<u32>>,
    ) -> (Result<u32, AppError>, u32) {
        let attempts = AtomicU32::new(0);
        let result = resilience
            .call(TIMEOUT, |_timeout| {
                let n = attempts.fetch_add(1, Ordering::SeqCst) as usize;
                let outcome = outcomes[n.min(outcomes.len() - 1)]();
                async move { outcome }
            })
            .await;
        (result, attempts.load(Ordering::SeqCst))
    }

    fn ok() -> Outcome<u32> {
        Outcome::Success(7)
    }
    fn transient() -> Outcome<u32> {
        Outcome::Transient { retry_after: None }
    }
    fn rejected() -> Outcome<u32> {
        Outcome::Rejected(AppError::UnprocessableEntity("no such venue".into()))
    }
    fn failure() -> Outcome<u32> {
        Outcome::Failure(AppError::service_unavailable("broken"))
    }

    fn retry_after(error: &AppError) -> Option<u64> {
        match error {
            AppError::ServiceUnavailable { retry_after, .. } => *retry_after,
            other => panic!("expected 503, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn success_on_the_first_attempt() {
        let (result, attempts) = run(&resilience(3, 5, 1000), vec![ok]).await;
        assert_eq!(result.unwrap(), 7);
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn retry_then_success() {
        let (result, attempts) = run(&resilience(3, 5, 1000), vec![transient, ok]).await;
        assert_eq!(result.unwrap(), 7);
        assert_eq!(attempts, 2);
    }

    #[tokio::test]
    async fn rejected_is_not_retried() {
        let (result, attempts) = run(&resilience(3, 5, 1000), vec![rejected]).await;
        assert!(matches!(result, Err(AppError::UnprocessableEntity(_))));
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn failure_is_not_retried() {
        let (result, attempts) = run(&resilience(3, 5, 1000), vec![failure]).await;
        assert!(result.is_err());
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn exhausted_retries_give_503_without_retry_after() {
        let (result, attempts) = run(&resilience(3, 5, 1000), vec![transient]).await;
        assert_eq!(retry_after(&result.unwrap_err()), None);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn waits_stay_within_the_cap() {
        let resilience = Resilience::new(
            "test-service",
            RetryConfig {
                max_attempts: 5,
                base_delay: Duration::from_millis(100),
                max_delay: Duration::from_millis(300),
            },
            BreakerConfig {
                failure_threshold: 5,
                open_duration: Duration::from_secs(30),
            },
        );
        assert_eq!(resilience.backoff_cap(1), Duration::from_millis(200));
        assert_eq!(resilience.backoff_cap(2), Duration::from_millis(300));
        assert_eq!(resilience.backoff_cap(40), Duration::from_millis(300));
        for retry in 1..5 {
            for _ in 0..200 {
                assert!(resilience.jitter(retry) <= Duration::from_millis(300));
            }
        }
    }

    #[tokio::test]
    async fn retry_after_is_a_minimum_wait() {
        let resilience = resilience(2, 5, 1000);
        let attempts = AtomicU32::new(0);
        let started = Instant::now();
        let result = resilience
            .call(TIMEOUT, |_| {
                let first = attempts.fetch_add(1, Ordering::SeqCst) == 0;
                async move {
                    if first {
                        Outcome::Transient {
                            retry_after: Some(Duration::from_millis(80)),
                        }
                    } else {
                        Outcome::Success(1)
                    }
                }
            })
            .await;
        assert_eq!(result.unwrap(), 1);
        assert!(started.elapsed() >= Duration::from_millis(80));
    }

    #[tokio::test]
    async fn no_attempt_that_cannot_finish_before_the_deadline() {
        let resilience = resilience(5, 5, 1000);
        let attempts = AtomicU32::new(0);
        let timeouts = Mutex::new(Vec::new());
        let deadline = Instant::now() + Duration::from_millis(30);
        let result = with_deadline(
            deadline,
            resilience.call(Duration::from_millis(40), |timeout| {
                attempts.fetch_add(1, Ordering::SeqCst);
                timeouts.lock().unwrap().push(timeout);
                async { Outcome::<u32>::Transient { retry_after: None } }
            }),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        // The attempt itself was limited to the time left, not the full 40 ms.
        assert!(timeouts.lock().unwrap()[0] <= Duration::from_millis(30));
    }

    #[tokio::test]
    async fn breaker_opens_at_the_threshold() {
        let resilience = resilience(1, 2, 1500);
        let _ = run(&resilience, vec![transient]).await;
        let _ = run(&resilience, vec![transient]).await;
        let (result, attempts) = run(&resilience, vec![ok]).await;
        assert_eq!(attempts, 0, "an open breaker does not call the service");
        assert_eq!(retry_after(&result.unwrap_err()), Some(2));
    }

    #[tokio::test]
    async fn trial_success_closes_the_breaker() {
        let resilience = resilience(1, 1, 100);
        let _ = run(&resilience, vec![failure]).await;
        assert_eq!(run(&resilience, vec![ok]).await.1, 0);
        tokio::time::sleep(Duration::from_millis(120)).await;
        let (result, attempts) = run(&resilience, vec![ok]).await;
        assert_eq!((result.unwrap(), attempts), (7, 1));
        assert_eq!(run(&resilience, vec![ok]).await.1, 1);
    }

    #[tokio::test]
    async fn trial_failure_opens_the_breaker_again() {
        let resilience = resilience(1, 1, 100);
        let _ = run(&resilience, vec![failure]).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(run(&resilience, vec![transient]).await.1, 1);
        let (result, attempts) = run(&resilience, vec![ok]).await;
        assert_eq!(attempts, 0);
        assert_eq!(retry_after(&result.unwrap_err()), Some(1));
    }

    #[tokio::test]
    async fn client_errors_keep_the_breaker_closed() {
        let resilience = resilience(1, 2, 1000);
        for _ in 0..5 {
            assert_eq!(run(&resilience, vec![rejected]).await.1, 1);
        }
        assert_eq!(run(&resilience, vec![ok]).await.1, 1);
    }

    #[tokio::test]
    async fn second_call_during_the_trial_is_refused() {
        let resilience = Arc::new(resilience(1, 1, 50));
        let _ = run(&resilience, vec![failure]).await;
        tokio::time::sleep(Duration::from_millis(60)).await;

        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let trial = {
            let resilience = resilience.clone();
            tokio::spawn(async move {
                let mut wait = Some(wait);
                resilience
                    .call(TIMEOUT, move |_| {
                        let wait = wait.take();
                        async move {
                            if let Some(wait) = wait {
                                let _ = wait.await;
                            }
                            Outcome::Success(1u32)
                        }
                    })
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (result, attempts) = run(&resilience, vec![ok]).await;
        assert_eq!(attempts, 0);
        assert_eq!(retry_after(&result.unwrap_err()), Some(1));

        release.send(()).unwrap();
        assert_eq!(trial.await.unwrap().unwrap(), 1);
        assert_eq!(run(&resilience, vec![ok]).await.1, 1);
    }

    #[tokio::test]
    async fn breaker_state_code_transitions_closed_open_half_open_closed() {
        let resilience = resilience(1, 2, 80);
        assert_eq!(resilience.breaker_state_code(), 0);
        let _ = run(&resilience, vec![transient]).await;
        assert_eq!(resilience.breaker_state_code(), 0);
        let _ = run(&resilience, vec![transient]).await;
        assert_eq!(resilience.breaker_state_code(), 2);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(resilience.breaker_state_code(), 1);
        assert_eq!(run(&resilience, vec![ok]).await.1, 1);
        assert_eq!(resilience.breaker_state_code(), 0);
    }
}
