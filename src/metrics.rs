//! Propagation health, dependency, rejection, process, and build metrics over
//! OTLP/HTTP (ADR-012).
//!
//! When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, a [`PeriodicReader`] exports
//! metrics to `<endpoint>/v1/metrics` every `OTEL_METRICS_EXPORT_INTERVAL_MS`:
//!
//! - Propagation gauges (`outbox.unsent`, `outbox.oldest_unsent.age`,
//!   `publish_job.due`), read on each export by one small SQL query.
//! - Counter `publish_job.events.published`, incremented by the publish job.
//! - Dependency metrics: `circuit_breaker.state{dependency}` (`0`/`1`/`2`),
//!   `resilience.retries{dependency}`, `db.pool.connections{state=idle|used}`,
//!   and `db.pool.acquire_timeouts`.
//! - Rejection metrics: `events.edits_rejected{reason}` and
//!   `auth.rejected{reason}`.
//! - Process metrics (`process.cpu.time`, `process.memory.usage`) from
//!   `/proc/self` on Linux, and `service.info{service.version}` = `1`.
//!
//! Without `OTEL_EXPORTER_OTLP_ENDPOINT`, no reader is created and no gauge SQL
//! query runs. Every setting is passed in code from `AppConfig`; the SDK's own
//! `OTEL_*` variables have no effect.

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter, MeterProvider};
use opentelemetry_otlp::{Protocol, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use sea_orm::DatabaseConnection;
use tokio::runtime::Handle;
use tracing::{error, warn};

use crate::config::{MetricsExportConfig, RetryConfig};
use crate::repository::{PropagationHealth, PropagationRepository};
use crate::telemetry;

/// Name of the meter that owns Event Service's metrics.
const METER_NAME: &str = "event-management";

/// Path of the OTLP/HTTP metrics receiver, appended to the endpoint.
const METRICS_PATH: &str = "/v1/metrics";

/// Linux auxiliary vector tag for `CLK_TCK` (clock ticks per second).
const AT_CLKTCK: usize = 17;

/// Standard Linux `USER_HZ` fallback when `/proc/self/auxv` cannot be read.
const DEFAULT_CLK_TCK: f64 = 100.0;

/// Reason an event authoring or edit request was rejected (ADR-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditRejectionReason {
    /// `409`: scheduled event whose sales window has opened.
    Locked,
    /// `422` or service-level `400`: domain or input validation failure.
    Validation,
    /// `404`: unknown event or event owned by another organizer.
    NotFound,
    /// `403`: caller role is not `ORGANIZER`.
    Forbidden,
}

impl EditRejectionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::Validation => "validation",
            Self::NotFound => "not_found",
            Self::Forbidden => "forbidden",
        }
    }
}

/// Reason a bearer authentication check was rejected (ADR-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthRejectionReason {
    /// JWT `exp` is in the past.
    Expired,
    /// JWT signature did not verify against `JWT_SECRET`.
    BadSignature,
    /// JWT header specified a disallowed or missing algorithm.
    BadAlg,
    /// Token could not be decoded, missed required claims, or had a non-UUID `sub`.
    Malformed,
    /// Protected endpoint received no `Authorization: Bearer <token>` header.
    Missing,
}

impl AuthRejectionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::BadSignature => "bad_signature",
            Self::BadAlg => "bad_alg",
            Self::Malformed => "malformed",
            Self::Missing => "missing",
        }
    }
}

/// Callback reading the current circuit breaker state (`0` closed, `1`
/// half-open, `2` open), or `None` once the owning `Resilience` is dropped.
type BreakerReader = Arc<dyn Fn() -> Option<u64> + Send + Sync>;
type BreakerRegistry = Arc<Mutex<Vec<(&'static str, BreakerReader)>>>;

/// Lightweight handle passed to `Resilience` to report `circuit_breaker.state`
/// and `resilience.retries` per outgoing dependency (ADR-012).
#[derive(Clone, Default)]
pub struct ResilienceMetrics {
    retries: Option<Counter<u64>>,
    breakers: Option<BreakerRegistry>,
}

impl ResilienceMetrics {
    /// A no-op handle used when metrics export is disabled or in tests that do
    /// not assert on resilience metrics.
    pub fn noop() -> Self {
        Self::default()
    }

    /// Registers a breaker state reader for `dependency`.
    pub fn register_breaker<F>(&self, dependency: &'static str, reader: F)
    where
        F: Fn() -> Option<u64> + Send + Sync + 'static,
    {
        if let Some(breakers) = &self.breakers {
            breakers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((dependency, Arc::new(reader)));
        }
    }

    /// Increments `resilience.retries{dependency}` by 1.
    pub fn record_retry(&self, dependency: &'static str) {
        if let Some(counter) = &self.retries {
            counter.add(1, &[KeyValue::new("dependency", dependency)]);
        }
    }
}

/// Lightweight handle for recording `db.pool.acquire_timeouts` (ADR-012).
#[derive(Clone, Default)]
pub struct DbMetrics {
    acquire_timeouts: Option<Counter<u64>>,
}

impl DbMetrics {
    /// A no-op handle used when metrics export is disabled or in tests that do
    /// not assert on database pool metrics.
    pub fn noop() -> Self {
        Self::default()
    }

    /// Increments `db.pool.acquire_timeouts` by 1.
    pub fn record_acquire_timeout(&self) {
        if let Some(counter) = &self.acquire_timeouts {
            counter.add(1, &[]);
        }
    }
}

/// Lightweight handle passed to `EventService` to record
/// `events.edits_rejected{reason}` (ADR-012).
#[derive(Clone, Default)]
pub struct EventMetrics {
    edits_rejected: Option<Counter<u64>>,
}

impl EventMetrics {
    /// A no-op handle used when metrics export is disabled or in tests that do
    /// not assert on event rejection metrics.
    pub fn noop() -> Self {
        Self::default()
    }

    /// Increments `events.edits_rejected{reason}` by 1.
    pub fn record_edit_rejected(&self, reason: EditRejectionReason) {
        if let Some(counter) = &self.edits_rejected {
            counter.add(1, &[KeyValue::new("reason", reason.as_str())]);
        }
    }
}

/// Lightweight handle passed to `Hs256TokenVerifier` and `Authenticated` to
/// record `auth.rejected{reason}` (ADR-012).
#[derive(Clone, Default)]
pub struct AuthMetrics {
    rejected: Option<Counter<u64>>,
}

impl AuthMetrics {
    /// A no-op handle used when metrics export is disabled or in tests that do
    /// not assert on auth rejection metrics.
    pub fn noop() -> Self {
        Self::default()
    }

    /// Increments `auth.rejected{reason}` by 1.
    pub fn record_rejected(&self, reason: AuthRejectionReason) {
        if let Some(counter) = &self.rejected {
            counter.add(1, &[KeyValue::new("reason", reason.as_str())]);
        }
    }
}

/// Lightweight handle passed to `publish_job` to record published events
/// without relying on a global OpenTelemetry meter provider.
#[derive(Clone, Default)]
pub struct PublishMetrics {
    published: Option<Counter<u64>>,
}

impl PublishMetrics {
    /// A no-op handle used when metrics export is disabled or in tests that do
    /// not assert on metrics.
    pub fn noop() -> Self {
        Self { published: None }
    }

    /// Increments `publish_job.events.published` by `count` (no ID attributes).
    pub fn record_published(&self, count: u64) {
        if let Some(counter) = &self.published {
            counter.add(count, &[]);
        }
    }
}

/// Handles produced when registering all service metrics on a meter.
#[derive(Clone, Default)]
struct MetricHandles {
    publish: PublishMetrics,
    resilience: ResilienceMetrics,
    db: DbMetrics,
    event: EventMetrics,
    auth: AuthMetrics,
}

/// What `main.rs` keeps for the life of the process: the meter provider, which
/// owns the periodic reader and observable gauge callbacks.
///
/// Call [`Metrics::shutdown`] before exit to flush the final metrics batch.
/// Dropping it shuts down with the same timeout.
pub struct Metrics {
    provider: Option<SdkMeterProvider>,
    flush_timeout: Duration,
    handles: MetricHandles,
    export_error: Option<String>,
}

impl Metrics {
    /// Whether the OTLP metrics reader is active.
    pub fn is_enabled(&self) -> bool {
        self.provider.is_some()
    }

    /// Handle for `publish_job` to increment `publish_job.events.published`.
    pub fn publish_handle(&self) -> PublishMetrics {
        self.handles.publish.clone()
    }

    /// Handle for `Resilience` to export breaker state and retry counts.
    pub fn resilience_handle(&self) -> ResilienceMetrics {
        self.handles.resilience.clone()
    }

    /// Handle for recording PostgreSQL pool acquire timeouts.
    pub fn db_handle(&self) -> DbMetrics {
        self.handles.db.clone()
    }

    /// Handle for `EventService` to record rejected edit reasons.
    pub fn event_handle(&self) -> EventMetrics {
        self.handles.event.clone()
    }

    /// Handle for `Hs256TokenVerifier` and `Authenticated` to record auth rejections.
    pub fn auth_handle(&self) -> AuthMetrics {
        self.handles.auth.clone()
    }

    /// Why metric export is off although an endpoint is set, if it is.
    pub fn export_error(&self) -> Option<&str> {
        self.export_error.as_deref()
    }

    /// Flushes pending metrics and stops the reader thread, waiting at most
    /// `OTEL_EXPORTER_OTLP_TIMEOUT_MS`. Blocks the calling thread: call it from
    /// `spawn_blocking` inside Tokio.
    pub fn shutdown(mut self) -> Result<(), String> {
        let Some(provider) = self.provider.take() else {
            return Ok(());
        };
        provider
            .shutdown_with_timeout(self.flush_timeout)
            .map_err(|err| err.to_string())
    }
}

impl Drop for Metrics {
    fn drop(&mut self) {
        if let Some(provider) = self.provider.take() {
            let _ = provider.shutdown_with_timeout(self.flush_timeout);
        }
    }
}

/// Initializes metric export for the process using the current Tokio runtime.
/// Logs an error and continues without metrics if the exporter cannot be built.
pub fn init(
    export: &MetricsExportConfig,
    retry: &RetryConfig,
    repo: PropagationRepository,
    visibility_lead_days: u32,
) -> Metrics {
    let metrics = build(export, retry, repo, visibility_lead_days, Handle::current());
    if let Some(err) = metrics.export_error() {
        error!(error = %err, "metrics export is off: the OTLP exporter could not be built");
    }
    metrics
}

/// Builds the meter provider and registers every instrument. Both `main.rs` and
/// integration tests call this so tests exercise the exact production setup.
pub fn build(
    export: &MetricsExportConfig,
    retry: &RetryConfig,
    repo: PropagationRepository,
    visibility_lead_days: u32,
    runtime: Handle,
) -> Metrics {
    let Some(endpoint) = &export.endpoint else {
        return Metrics {
            provider: None,
            flush_timeout: export.timeout,
            handles: MetricHandles::default(),
            export_error: None,
        };
    };

    let reader = match periodic_reader(endpoint, export, retry) {
        Ok(reader) => reader,
        Err(err) => {
            return Metrics {
                provider: None,
                flush_timeout: export.timeout,
                handles: MetricHandles::default(),
                export_error: Some(err),
            };
        }
    };

    let provider = SdkMeterProvider::builder()
        .with_resource(telemetry::resource(&export.service_name))
        .with_reader(reader)
        .build();

    let meter = provider.meter(METER_NAME);
    let handles = register_instruments(&meter, repo, visibility_lead_days, runtime);

    Metrics {
        provider: Some(provider),
        flush_timeout: export.timeout,
        handles,
        export_error: None,
    }
}

/// Builds the OTLP/HTTP metric exporter wrapped in a `PeriodicReader`, with
/// every setting explicit so SDK `OTEL_*` variables have no effect.
fn periodic_reader(
    endpoint: &str,
    export: &MetricsExportConfig,
    retry: &RetryConfig,
) -> Result<PeriodicReader<opentelemetry_otlp::MetricExporter>, String> {
    let exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_temporality(Temporality::Cumulative)
        .with_endpoint(format!("{endpoint}{METRICS_PATH}"))
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(export.timeout)
        .with_retry_policy(telemetry::retry_policy(retry))
        .build()
        .map_err(|err| err.to_string())?;

    Ok(PeriodicReader::builder(exporter)
        .with_interval(export.interval)
        .build())
}

/// Shares one `PropagationRepository::health_snapshot` query across the three
/// propagation health gauge callbacks invoked during a single export cycle.
struct PropagationCache {
    repo: PropagationRepository,
    visibility_lead_days: u32,
    runtime: Handle,
    state: Mutex<CacheState>,
}

#[derive(Default)]
struct CacheState {
    snapshot: Option<(Instant, Option<PropagationHealth>)>,
    reads_remaining: u8,
}

impl PropagationCache {
    const GAUGE_COUNT: u8 = 3;
    const MAX_CYCLE_AGE: Duration = Duration::from_secs(1);

    fn new(repo: PropagationRepository, visibility_lead_days: u32, runtime: Handle) -> Self {
        Self {
            repo,
            visibility_lead_days,
            runtime,
            state: Mutex::new(CacheState::default()),
        }
    }

    fn read(&self) -> Option<PropagationHealth> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let reusable = state
            .snapshot
            .filter(|(at, _)| state.reads_remaining > 0 && at.elapsed() < Self::MAX_CYCLE_AGE);
        if let Some((_, health)) = reusable {
            state.reads_remaining -= 1;
            if state.reads_remaining == 0 {
                state.snapshot = None;
            }
            return health;
        }

        let health = match self
            .runtime
            .block_on(self.repo.health_snapshot(self.visibility_lead_days))
        {
            Ok(health) => Some(health),
            Err(err) => {
                warn!(error = %err, "propagation health metrics query failed");
                None
            }
        };
        state.snapshot = Some((Instant::now(), health));
        state.reads_remaining = Self::GAUGE_COUNT - 1;
        health
    }
}

/// Registers propagation health gauges (one SQL query per export), the publish
/// counter, dependency/pool metrics, edit/auth rejection counters, process
/// CPU/memory gauges, and `service.info`.
fn register_instruments(
    meter: &Meter,
    repo: PropagationRepository,
    visibility_lead_days: u32,
    runtime: Handle,
) -> MetricHandles {
    let pg_pool = match repo.connection() {
        DatabaseConnection::SqlxPostgresPoolConnection(_) => {
            Some(repo.connection().get_postgres_connection_pool().clone())
        }
        _ => None,
    };

    let db_acquire_timeouts = meter
        .u64_counter("db.pool.acquire_timeouts")
        .with_unit("{timeout}")
        .with_description("PostgreSQL connection pool acquire timeout errors")
        .build();
    let db_metrics = DbMetrics {
        acquire_timeouts: Some(db_acquire_timeouts),
    };

    // 1. Propagation health gauges — read together in one SQL query per export.
    let cache_repo =
        PropagationRepository::with_metrics(repo.connection().clone(), db_metrics.clone());
    let cache = Arc::new(PropagationCache::new(
        cache_repo,
        visibility_lead_days,
        runtime,
    ));

    let unsent_cache = Arc::clone(&cache);
    let _outbox_unsent = meter
        .u64_observable_gauge("outbox.unsent")
        .with_unit("{row}")
        .with_description("Unsent rows currently waiting in the outbox table")
        .with_callback(move |observer| {
            if let Some(health) = unsent_cache.read() {
                observer.observe(health.outbox_unsent, &[]);
            }
        })
        .build();

    let age_cache = Arc::clone(&cache);
    let _outbox_oldest_age = meter
        .f64_observable_gauge("outbox.oldest_unsent.age")
        .with_unit("s")
        .with_description("Age in seconds of the oldest unsent outbox row (0 when empty)")
        .with_callback(move |observer| {
            if let Some(health) = age_cache.read() {
                observer.observe(health.outbox_oldest_unsent_age_seconds, &[]);
            }
        })
        .build();

    let due_cache = cache;
    let _publish_job_due = meter
        .u64_observable_gauge("publish_job.due")
        .with_unit("{event}")
        .with_description("Scheduled unpublished events past their visibility moment")
        .with_callback(move |observer| {
            if let Some(health) = due_cache.read() {
                observer.observe(health.publish_job_due, &[]);
            }
        })
        .build();

    // 2. Publish counter — incremented by publish_job::drain.
    let published_counter = meter
        .u64_counter("publish_job.events.published")
        .with_unit("{event}")
        .with_description("Events published by the scheduled publish job")
        .build();

    // 3. Build info gauge — constant 1 with crate version.
    let _service_info = meter
        .u64_observable_gauge("service.info")
        .with_description("Constant 1 carrying the running service version")
        .with_callback(|observer| {
            observer.observe(
                1,
                &[KeyValue::new("service.version", env!("CARGO_PKG_VERSION"))],
            );
        })
        .build();

    // 4. Process CPU and memory from /proc/self (Linux; no-op when absent).
    let clk_tck = read_clk_tck();
    let _process_cpu_time = meter
        .f64_observable_counter("process.cpu.time")
        .with_unit("s")
        .with_description("Total CPU time consumed by this process")
        .with_callback(move |observer| {
            if let Some((user_s, system_s)) = read_process_cpu_time(clk_tck) {
                observer.observe(user_s, &[KeyValue::new("cpu.mode", "user")]);
                observer.observe(system_s, &[KeyValue::new("cpu.mode", "system")]);
            }
        })
        .build();

    let _process_memory_usage = meter
        .u64_observable_gauge("process.memory.usage")
        .with_unit("By")
        .with_description("Resident set size (VmRSS) of this process in bytes")
        .with_callback(|observer| {
            if let Some(rss_bytes) = read_process_memory_usage() {
                observer.observe(rss_bytes, &[]);
            }
        })
        .build();

    // 5. Dependency resilience metrics — breaker state gauge and retry counter.
    let breakers: BreakerRegistry = Arc::new(Mutex::new(Vec::new()));
    let observed_breakers = Arc::clone(&breakers);
    let _circuit_breaker_state = meter
        .u64_observable_gauge("circuit_breaker.state")
        .with_description("Circuit breaker state per dependency (0 closed, 1 half-open, 2 open)")
        .with_callback(move |observer| {
            let entries = observed_breakers.lock().unwrap_or_else(|e| e.into_inner());
            for (dependency, read_state) in entries.iter() {
                if let Some(state) = read_state() {
                    observer.observe(state, &[KeyValue::new("dependency", *dependency)]);
                }
            }
        })
        .build();

    let resilience_retries = meter
        .u64_counter("resilience.retries")
        .with_unit("{retry}")
        .with_description("Outgoing call retry attempts executed per dependency")
        .build();

    // 6. Database connection pool usage and acquire timeouts.
    let _db_pool_connections = meter
        .u64_observable_gauge("db.pool.connections")
        .with_unit("{connection}")
        .with_description("PostgreSQL pool connections by state (idle or used)")
        .with_callback(move |observer| {
            if let Some(pool) = &pg_pool {
                let total = u64::from(pool.size());
                let idle = u64::try_from(pool.num_idle()).unwrap_or(total).min(total);
                let used = total.saturating_sub(idle);
                observer.observe(idle, &[KeyValue::new("state", "idle")]);
                observer.observe(used, &[KeyValue::new("state", "used")]);
            }
        })
        .build();

    // 7. Rejection counters — event edits and bearer authentication.
    let edits_rejected = meter
        .u64_counter("events.edits_rejected")
        .with_unit("{rejection}")
        .with_description("Rejected event authoring and edit requests by reason")
        .build();

    let auth_rejected = meter
        .u64_counter("auth.rejected")
        .with_unit("{rejection}")
        .with_description("Rejected bearer authentication attempts by reason")
        .build();

    MetricHandles {
        publish: PublishMetrics {
            published: Some(published_counter),
        },
        resilience: ResilienceMetrics {
            retries: Some(resilience_retries),
            breakers: Some(breakers),
        },
        db: db_metrics,
        event: EventMetrics {
            edits_rejected: Some(edits_rejected),
        },
        auth: AuthMetrics {
            rejected: Some(auth_rejected),
        },
    }
}

/// Reads user and system CPU seconds from `/proc/self/stat`.
fn read_process_cpu_time(clk_tck: f64) -> Option<(f64, f64)> {
    let contents = fs::read_to_string("/proc/self/stat").ok()?;
    parse_proc_stat(&contents, clk_tck)
}

/// Parses `(utime_seconds, stime_seconds)` from a `/proc/self/stat` line.
/// Locates the final `')'` first because the command name (`comm`) may contain
/// spaces or parentheses.
fn parse_proc_stat(contents: &str, clk_tck: f64) -> Option<(f64, f64)> {
    if !clk_tck.is_finite() || clk_tck <= 0.0 {
        return None;
    }
    let after_comm = contents.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    // After `comm` (field 2), index 0 is `state` (field 3), so:
    // field 14 (`utime`) is index 11, field 15 (`stime`) is index 12.
    let utime_ticks: f64 = fields.nth(11)?.parse().ok()?;
    let stime_ticks: f64 = fields.next()?.parse().ok()?;
    Some((utime_ticks / clk_tck, stime_ticks / clk_tck))
}

/// Reads resident memory (`VmRSS`) in bytes from `/proc/self/status`.
fn read_process_memory_usage() -> Option<u64> {
    let contents = fs::read_to_string("/proc/self/status").ok()?;
    parse_proc_status_rss(&contents)
}

/// Parses `VmRSS:` in kilobytes from `/proc/self/status` and returns bytes.
fn parse_proc_status_rss(contents: &str) -> Option<u64> {
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return kb.checked_mul(1024);
        }
    }
    None
}

/// Reads `AT_CLKTCK` from `/proc/self/auxv`, falling back to `100.0`.
fn read_clk_tck() -> f64 {
    fs::read("/proc/self/auxv")
        .ok()
        .and_then(|bytes| parse_auxv_clk_tck(&bytes))
        .unwrap_or(DEFAULT_CLK_TCK)
}

/// Parses `(tag, value)` native-endian `usize` pairs from `/proc/self/auxv`.
fn parse_auxv_clk_tck(bytes: &[u8]) -> Option<f64> {
    let word = std::mem::size_of::<usize>();
    let mut chunks = bytes.chunks_exact(word * 2);
    for pair in &mut chunks {
        let tag = usize::from_ne_bytes(pair[..word].try_into().ok()?);
        let value = usize::from_ne_bytes(pair[word..].try_into().ok()?);
        if tag == 0 {
            break;
        }
        if tag == AT_CLKTCK && value > 0 {
            return Some(value as f64);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proc_stat_handles_spaces_and_parens_in_comm() {
        // Fields: pid (comm) state ppid pgrp session tty_nr tpgid flags minflt cminflt majflt cmajflt utime stime
        let sample =
            "42 (event (api) worker) S 1 42 42 0 -1 4194304 100 0 0 0 250 75 0 0 20 0 4 0 1234";
        let (user, system) = parse_proc_stat(sample, 100.0).unwrap();
        assert!((user - 2.5).abs() < f64::EPSILON);
        assert!((system - 0.75).abs() < f64::EPSILON);
    }

    #[test]
    fn parse_proc_stat_rejects_malformed_or_zero_clk_tck() {
        assert_eq!(parse_proc_stat("not a stat line", 100.0), None);
        assert_eq!(
            parse_proc_stat("42 (app) S 1 2 3 4 5 6 7 8 9 10 100 50", 0.0),
            None
        );
    }

    #[test]
    fn parse_proc_status_rss_converts_kb_to_bytes() {
        let sample =
            "Name:\teventManagement\nVmPeak:\t123456 kB\nVmRSS:\t  40960 kB\nThreads:\t8\n";
        assert_eq!(parse_proc_status_rss(sample), Some(40_960 * 1024));
    }

    #[test]
    fn parse_proc_status_rss_returns_none_when_missing() {
        assert_eq!(parse_proc_status_rss("Name:\teventManagement\n"), None);
    }

    #[test]
    fn parse_auxv_clk_tck_finds_at_clktck() {
        let mut bytes = Vec::new();
        for (tag, value) in [(3usize, 0x1000usize), (AT_CLKTCK, 100usize), (0, 0)] {
            bytes.extend_from_slice(&tag.to_ne_bytes());
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        assert_eq!(parse_auxv_clk_tck(&bytes), Some(100.0));
    }

    #[test]
    fn noop_handles_do_not_panic() {
        PublishMetrics::noop().record_published(3);
        let resilience = ResilienceMetrics::noop();
        resilience.register_breaker("venue-service", || Some(0));
        resilience.record_retry("venue-service");
        DbMetrics::noop().record_acquire_timeout();
        EventMetrics::noop().record_edit_rejected(EditRejectionReason::Locked);
        AuthMetrics::noop().record_rejected(AuthRejectionReason::Expired);
    }

    #[test]
    fn rejection_reason_labels_match_contract() {
        assert_eq!(EditRejectionReason::Locked.as_str(), "locked");
        assert_eq!(EditRejectionReason::Validation.as_str(), "validation");
        assert_eq!(EditRejectionReason::NotFound.as_str(), "not_found");
        assert_eq!(EditRejectionReason::Forbidden.as_str(), "forbidden");

        assert_eq!(AuthRejectionReason::Expired.as_str(), "expired");
        assert_eq!(AuthRejectionReason::BadSignature.as_str(), "bad_signature");
        assert_eq!(AuthRejectionReason::BadAlg.as_str(), "bad_alg");
        assert_eq!(AuthRejectionReason::Malformed.as_str(), "malformed");
        assert_eq!(AuthRejectionReason::Missing.as_str(), "missing");
    }
}
