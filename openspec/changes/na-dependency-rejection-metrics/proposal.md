# NA: Dependency and rejection metrics (observability 6/6)

GitHub issue #55, the sixth and final slice of epic #56. It builds on #54 (#68).

## Why

Propagation health metrics (#54) show whether events are leaving the outbox and being published, and Tempo span metrics show HTTP traffic, latency, and error rates. Neither explains **why** requests fail when something goes wrong:

- An open circuit breaker short-circuits before calling Venue Service, so it produces no client spans.
- A saturated PostgreSQL connection pool causes `503` responses via `PoolTimedOut`, which looks identical to other `503` causes in span metrics.
- A `JWT_SECRET` mismatch between Event Service and Auth Service produces `401` responses whose body intentionally omits the reason (ADR-007), hiding whether tokens are missing, expired, or failing signature verification.
- Organizers attempting to edit locked events (`409`), unowned events (`404`), non-organizer calls (`403`), or invalid payloads (`422`/`400`) need a breakdown by rejection reason without leaking entity IDs.

## What Changes

- **Resilience metrics** (per outgoing dependency, e.g. `dependency="venue-service"`):
  - `circuit_breaker.state{dependency}` (observable gauge): `0` closed, `1` half-open, `2` open.
  - `resilience.retries{dependency}` (counter): incremented by `1` for each retry attempt actually executed (attempt 2+).
- **Database pool metrics**:
  - `db.pool.connections{state}` (observable gauge): current `sqlx::PgPool` connection counts with `state="idle"` (`num_idle()`) and `state="used"` (`size() - num_idle()`).
  - `db.pool.acquire_timeouts` (counter): incremented by `1` whenever SeaORM / sqlx returns a pool acquire timeout (`DbErr::ConnectionAcquire(ConnAcquireErr::Timeout)` or `sqlx::Error::PoolTimedOut`).
- **Event edit rejection counter**:
  - `events.edits_rejected{reason}` (counter): incremented on rejected authoring/edit operations (`create_event`, `patch_event`, `set_sales_window`, `set_venue`, `schedule_event`) with `reason` in `locked` (`409`), `validation` (`422` / service-level `400`), `not_found` (`404`), or `forbidden` (`403`).
- **Authentication rejection counter**:
  - `auth.rejected{reason}` (counter): incremented on rejected bearer authentication with `reason` in `expired`, `bad_signature`, `bad_alg`, `malformed`, or `missing`. Public endpoints using `MaybeAuthenticated` do not count missing headers as rejections, while rejected tokens passed to them are still counted.
- **Exporter hygiene**: pin `Temporality::Cumulative` on `MetricExporter` so `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` cannot override Prometheus-compatible cumulative aggregation.
- **Strict cardinality & no new crates or variables**:
  - No new crates are added to `Cargo.toml`.
  - No new environment variables are introduced; all six metrics export over the existing OTLP/HTTP metrics pipeline configured by `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_METRICS_EXPORT_INTERVAL_MS`.
  - No metric attribute holds an identifier (`event`, `organizer`, `venue`, `key`, `outbox_id`).
- **Docs**: amend ADR-012 with the dependency and rejection metric set and update its status header.

## Capabilities

### Modified Capabilities

- `observability-metrics`: adds `circuit_breaker.state`, `resilience.retries`, `db.pool.connections`, `db.pool.acquire_timeouts`, `events.edits_rejected`, and `auth.rejected` to the OTLP/HTTP metrics export.

## Impact

- **Code:**
  - `src/metrics.rs`: register the six new instruments on the existing `SdkMeterProvider`, pin `Temporality::Cumulative`, and expose lightweight cloneable handles (`ResilienceMetrics`, `DbMetrics`, `EventMetrics`, `AuthMetrics`) with no-op defaults.
  - `src/service/resilience.rs`: share `BreakerState` behind `Arc<Mutex<_>>` so a weak observer callback reports `circuit_breaker.state{dependency}` (`0`/`1`/`2`), and increment `resilience.retries{dependency}` when retry attempts run.
  - `src/core/error.rs`: add `is_pool_acquire_timeout` helper on `DbErr` / `AppError`.
  - `src/repository/propagation_repo.rs`: expose `connection(&self) -> &DatabaseConnection` for `db.pool.connections`, and accept `DbMetrics` via `with_metrics` to record acquire timeouts in background jobs.
  - `src/service/event_srv.rs`: accept `EventMetrics` and `DbMetrics` via `with_metrics` to record `events.edits_rejected{reason}` on write operations and `db.pool.acquire_timeouts` on any database acquire timeout.
  - `src/service/token_verifier.rs` and `src/api/auth.rs`: classify JWT verification failures into `expired`, `bad_signature`, `bad_alg`, and `malformed` in `Hs256TokenVerifier`, and record `missing` in `Authenticated` when no bearer token is sent (without changing the `401` response body).
  - `src/lib.rs` and `src/main.rs`: add `auth_metrics: AuthMetrics` to `AppState` and initialize `metrics::init` before constructing `HttpVenueClient`, `EventService`, `Hs256TokenVerifier`, `AppState`, `publish_job`, and `outbox_relay`.
- **Tests:**
  - `tests/common/mod.rs`: keep existing helpers using no-op metrics and add metrics-wired test router helper.
  - `tests/metrics_export_test.rs`: wire tests against real PostgreSQL, `VenueStub`, real `HS256` tokens, real Axum router, and `OtlpStub` covering every new metric, attribute value, and cardinality invariant.
- **API:** no change. `openapi.yml` stays untouched.
- **Docs:** ADR-012 in `docs/event-propagation/adrs-event-propagation.md`.
