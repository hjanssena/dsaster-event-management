# Design — Dependency and Rejection Metrics (#55)

## Architecture & Module Boundaries

Event Service keeps all OpenTelemetry metric state owned by `Metrics` (`src/metrics.rs`) with no global meter provider, so parallel integration tests remain completely isolated. Each layer receives a small, cloneable handle (`Default` = no-op) from `Metrics`, preserving the strict layered architecture:

- **`src/metrics.rs`**:
  - Pins `Temporality::Cumulative` on `MetricExporter::builder()` so `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` cannot override Prometheus-compatible cumulative temporality.
  - Registers six new instruments inside `register_instruments` (only when `OTEL_EXPORTER_OTLP_ENDPOINT` is set):
    1. `circuit_breaker.state` (`u64_observable_gauge`): reads a shared `Arc<Mutex<Vec<(&'static str, WeakBreakerReader)>>>` registry populated by `Resilience::with_metrics`. Dropped `Resilience` instances whose `Weak` fails to upgrade are skipped.
    2. `resilience.retries` (`u64_counter`, unit `"{retry}"`): wrapped in `ResilienceMetrics`.
    3. `db.pool.connections` (`u64_observable_gauge`, unit `"{connection}"`): clones the underlying `sea_orm::sqlx::PgPool` from `PropagationRepository::connection()` (matching `DatabaseConnection::SqlxPostgresPoolConnection`) and observes `state="idle"` (`num_idle().min(size)`) and `state="used"` (`size.saturating_sub(idle)`) in memory with zero SQL queries.
    4. `db.pool.acquire_timeouts` (`u64_counter`, unit `"{timeout}"`): wrapped in `DbMetrics`.
    5. `events.edits_rejected` (`u64_counter`, unit `"{rejection}"`): wrapped in `EventMetrics`, accepting a typed `EditRejectionReason` enum (`Locked`, `Validation`, `NotFound`, `Forbidden`) so attribute values are compile-time constrained.
    6. `auth.rejected` (`u64_counter`, unit `"{rejection}"`): wrapped in `AuthMetrics`, accepting a typed `AuthRejectionReason` enum (`Expired`, `BadSignature`, `BadAlg`, `Malformed`, `Missing`).
  - Exposes `resilience_handle()`, `db_handle()`, `event_handle()`, and `auth_handle()` alongside the existing `publish_handle()`. When `OTEL_EXPORTER_OTLP_ENDPOINT` is unset, every handle is a no-op and no reader or gauge callback runs.

- **`src/service/resilience.rs`**:
  - Stores `state: Arc<Mutex<BreakerState>>` and `metrics: ResilienceMetrics`.
  - Adds `Resilience::with_metrics(service, retry, breaker, metrics)` (keeping `Resilience::new` as a thin wrapper with `ResilienceMetrics::noop()`).
  - Registers a `Weak<Mutex<BreakerState>>` observer with `metrics` returning:
    - `0` for `BreakerState::Closed { .. }`
    - `1` for `BreakerState::HalfOpen { .. }` or `BreakerState::Open { until }` once `Instant::now() >= until` (eligible for a half-open trial, avoiding stale open alerts when idle)
    - `2` for `BreakerState::Open { until }` while `Instant::now() < until`
  - Increments `self.metrics.record_retry(self.service)` inside `Resilience::call` right before executing each attempt with `number > 1` (after checking the request deadline, so only retry attempts that actually run are counted).

- **`src/core/error.rs`**:
  - Adds `pub(crate) fn is_pool_acquire_timeout_db_err(err: &DbErr) -> bool` matching `DbErr::ConnectionAcquire(ConnAcquireErr::Timeout)` and `DbErr::Query(RuntimeErr::SqlxError(Error::PoolTimedOut)) | DbErr::Exec(RuntimeErr::SqlxError(Error::PoolTimedOut))`.
  - Adds `AppError::is_pool_acquire_timeout(&self) -> bool`.

- **`src/repository/propagation_repo.rs`**:
  - Adds `pub fn connection(&self) -> &DatabaseConnection` and `PropagationRepository::with_metrics(db, db_metrics: DbMetrics)` (keeping `new(db)` with `DbMetrics::noop()`).
  - Records `db.pool.acquire_timeouts` if any of `publish_next_due`, `purge_expired_keys`, `relay_batch`, or `health_snapshot` returns a pool acquire timeout.

- **`src/service/event_srv.rs`**:
  - Adds `EventService::with_metrics(..., event_metrics: EventMetrics, db_metrics: DbMetrics)` (keeping `EventService::new` with no-op handles).
  - Wraps all 5 write methods (`create_event`, `patch_event`, `set_sales_window`, `set_venue`, `schedule_event`) with `observe_edit(result)`:
    - `AppError::Conflict(_)` → `EditRejectionReason::Locked`
    - `AppError::UnprocessableEntity(_) | AppError::BadRequest(_)` → `EditRejectionReason::Validation`
    - `AppError::NotFound(_)` → `EditRejectionReason::NotFound`
    - `AppError::Forbidden(_)` → `EditRejectionReason::Forbidden`
    - `AppError::DatabaseError(err)` with `is_pool_acquire_timeout` → `db_metrics.record_acquire_timeout()`
    - `ServiceUnavailable` / `InternalServerError` / other DB errors → not counted as edit rejections.
  - Wraps read methods (`get_event`, `list_events`, `list_my_events`) with `observe_db(result)` so pool acquire timeouts on reads are counted without counting read `404`/`403` as edit rejections.

- **`src/service/token_verifier.rs` and `src/api/auth.rs`**:
  - `Hs256TokenVerifier` gains `with_metrics(secret, auth_metrics: AuthMetrics)` (keeping `new(secret)` with `AuthMetrics::noop()`).
  - `decode` returns `Result<Identity, (AuthRejectionReason, String)>`:
    - `ErrorKind::ExpiredSignature` → `Expired`
    - `ErrorKind::InvalidSignature` → `BadSignature`
    - `ErrorKind::InvalidAlgorithm | ErrorKind::InvalidAlgorithmName | ErrorKind::MissingAlgorithm` → `BadAlg`
    - All other `jsonwebtoken` errors (`InvalidToken`, `Base64`, `Json`, `Utf8`, `MissingRequiredClaim`, etc.) and non-UUID `sub` → `Malformed`
  - `TokenVerifier::verify` records the classified reason via `self.metrics.record_rejected(reason)` and still returns `AppError::Unauthorized(INVALID_TOKEN_MESSAGE.to_string())`, preserving ADR-007 (never revealing which check failed).
  - `AppState` gains `pub auth_metrics: AuthMetrics`. In `src/api/auth.rs`, `Authenticated::from_request_parts` records `AuthRejectionReason::Missing` when `bearer_token(parts)` is `None`. `MaybeAuthenticated` does not record `Missing` when no header is sent, while invalid tokens sent on public endpoints still pass through `token_verifier.verify` and are recorded.

- **`src/main.rs`**:
  - Initializes `metrics::init` immediately after `Migrator::up` (once `event_db` is connected and migrated), then passes:
    - `metrics.resilience_handle()` into `Resilience::with_metrics("venue-service", ...)`
    - `metrics.event_handle()` and `metrics.db_handle()` into `EventService::with_metrics(...)`
    - `metrics.auth_handle()` into `Hs256TokenVerifier::with_metrics(...)` and `AppState::auth_metrics`
    - `metrics.db_handle()` into `PropagationRepository::with_metrics(...)` for `publish_job::spawn` and `outbox_relay::spawn`
    - `metrics.publish_handle()` into `publish_job::spawn`

## Testing Strategy (ADR-011)

All tests run on the wire with real PostgreSQL, `VenueStub`, real `HS256` tokens, the real Axum router, and `OtlpStub` (`/v1/metrics`), with zero mocks:
- Breaker state (`0` → `2` → `1`/`0`) and retry counter (`503` → `200` increments `resilience.retries` by `1`) tested via `HttpVenueClient` against `VenueStub`.
- `db.pool.connections{state=idle|used}` verified directly against the real PostgreSQL test database.
- `db.pool.acquire_timeouts` tested with a real `max_connections(1)` PostgreSQL pool and short `acquire_timeout`, holding the single connection in an open transaction while sending a request that times out with `503`.
- `events.edits_rejected` tested through the real router for `locked` (`409`), `validation` (`422`), `not_found` (`404`), and `forbidden` (`403`).
- `auth.rejected` tested through the real router for `expired`, `bad_signature`, `bad_alg`, `malformed`, and `missing`, plus verifying an anonymous `GET /api/v1/events/{id}` does not increment `missing`.
- Cardinality test extended to assert none of the new metrics carry forbidden ID attributes.
