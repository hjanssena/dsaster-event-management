# observability-metrics Delta Specification

## ADDED Requirements

### Requirement: Circuit breaker state and retry counts are exported per dependency
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL export:
- `circuit_breaker.state` as a gauge with attribute `dependency` (for example `venue-service`), reporting `0` when closed, `1` when half-open (including once an open window has elapsed and a trial call is due), and `2` while open and rejecting calls.
- `resilience.retries` as a counter with attribute `dependency`, incremented by `1` for each retry attempt (attempt 2 and above) executed by `Resilience::call`.

Neither metric SHALL carry any identifier attribute.

#### Scenario: Circuit breaker opens after consecutive Venue Service failures
- **WHEN** Venue Service fails consecutively until `CIRCUIT_BREAKER_FAILURE_THRESHOLD` is reached and the breaker opens
- **THEN** the exported metrics include `circuit_breaker.state` with `dependency = "venue-service"` and value `2`
- **AND** once the open window elapses and a trial call succeeds, a subsequent export reports `circuit_breaker.state` with `dependency = "venue-service"` and value `0`

#### Scenario: Retried outgoing call increments retry counter
- **WHEN** Venue Service answers the first attempt with `503` and the retry attempt with `200`
- **THEN** `resilience.retries` with `dependency = "venue-service"` increases by `1`

### Requirement: Database connection pool usage and acquire timeouts are exported
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL export:
- `db.pool.connections` as a gauge with attribute `state` set to `"idle"` and `"used"`, read from the PostgreSQL `sqlx::PgPool` (`num_idle()` and `size() - num_idle()`) on each export cycle without executing a SQL query.
- `db.pool.acquire_timeouts` as a counter incremented by `1` whenever acquiring a connection from the pool fails with a pool acquire timeout (`DbErr::ConnectionAcquire(ConnAcquireErr::Timeout)` or `sqlx::Error::PoolTimedOut`).

#### Scenario: Pool gauges report idle and used connections
- **WHEN** Event Service exports metrics while connected to PostgreSQL
- **THEN** the export includes `db.pool.connections` data points for both `state = "idle"` and `state = "used"` with non-negative integer counts

#### Scenario: Saturated pool increments acquire timeouts counter
- **WHEN** all connections in a pool are held open past `DB_POOL_ACQUIRE_TIMEOUT_MS` and a request fails with a pool acquire timeout (`503`)
- **THEN** `db.pool.acquire_timeouts` increases by `1`

### Requirement: Rejected event edits are counted by reason
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL export `events.edits_rejected` as a counter with attribute `reason`, incremented by `1` whenever an authoring or edit operation (`create_event`, `patch_event`, `set_sales_window`, `set_venue`, `schedule_event`) is rejected:
- `reason = "locked"` when the event is locked because sales have opened (`409`).
- `reason = "validation"` when a domain or service validation rule fails (`422` or service-level `400`).
- `reason = "not_found"` when the event does not exist or belongs to another organizer (`404`).
- `reason = "forbidden"` when the caller's role is not `ORGANIZER` (`403`).

Read endpoints (`get_event`, `list_events`, `list_my_events`) and infrastructure failures (`503`, `500`) SHALL NOT increment `events.edits_rejected`. No event, organizer, or venue identifier SHALL appear as an attribute.

#### Scenario: Locked event edit counts reason locked
- **WHEN** an organizer attempts to edit a scheduled event whose sales have already opened and receives `409`
- **THEN** `events.edits_rejected` with `reason = "locked"` increases by `1`

#### Scenario: Validation, not-found, and forbidden edit rejections are counted by reason
- **WHEN** edit requests fail with a validation rule violation (`422`), an unknown or unowned event id (`404`), and a non-organizer token (`403`)
- **THEN** `events.edits_rejected` increases by `1` each for `reason = "validation"`, `reason = "not_found"`, and `reason = "forbidden"`

### Requirement: Rejected authentication attempts are counted by reason
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL export `auth.rejected` as a counter with attribute `reason`, incremented by `1` whenever bearer authentication fails:
- `reason = "expired"` when the JWT's `exp` claim is in the past.
- `reason = "bad_signature"` when the JWT signature does not match `JWT_SECRET`.
- `reason = "bad_alg"` when the JWT header specifies a disallowed or missing algorithm (such as `HS512`).
- `reason = "malformed"` when the token cannot be parsed, is missing required claims (`exp`, `role`, `sub`), or has a non-UUID `sub`.
- `reason = "missing"` when a protected endpoint (`Authenticated`) receives no valid `Authorization: Bearer <token>` header.

A public endpoint (`MaybeAuthenticated`) called without an `Authorization` header SHALL NOT increment `auth.rejected`. Recording the reason SHALL NOT change any `401` response body (ADR-007).

#### Scenario: Expired and wrong-secret tokens count expired and bad_signature
- **WHEN** protected requests are sent with an expired token and with a token signed with a different `JWT_SECRET`
- **THEN** both requests receive `401` with the generic invalid-token message
- **AND** `auth.rejected` increases by `1` for `reason = "expired"` and by `1` for `reason = "bad_signature"`

#### Scenario: Disallowed algorithm, malformed, and missing tokens are counted by reason
- **WHEN** protected requests are sent with an `HS512` token, a non-JWT string, and no `Authorization` header
- **THEN** `auth.rejected` increases by `1` each for `reason = "bad_alg"`, `reason = "malformed"`, and `reason = "missing"`

#### Scenario: Anonymous public read does not count as missing auth
- **WHEN** a client requests `GET /api/v1/events/{id}` without an `Authorization` header
- **THEN** `auth.rejected` with `reason = "missing"` does not increase
