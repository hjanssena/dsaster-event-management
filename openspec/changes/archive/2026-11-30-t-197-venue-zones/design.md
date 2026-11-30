# Design: T-197 venue zones, retries and circuit breaker

## Context

See proposal.md (Why). The code that shapes the approach:

- **Venue client.**
  - `src/service/venue_client.rs` has `VenueClient::verify_venue_exists`, `MockVenueClient`, and `HttpVenueClient`, which has a client-wide reqwest timeout and an optional fixed token.
  - Nothing calls it since #195; `main.rs` doesn't build it.
- **Edit path (#196).**
  - `EventRepository::update_event(id, organizer, lead_days, decide)` locks the row, checks the sale lock, then calls `decide(&event, ZoneSummary)`.
  - It applies an `EventUpdate` with one version increment, publishes at the visibility moment and writes the outbox row.
  - `EventUpdate` has no zone or venue fields yet.
- **Configuration.**
  - `AppConfig` reads `RetryConfig` (`max_attempts`, `base_delay`, `max_delay`) and `BreakerConfig` (`failure_threshold`, `open_duration`), but nothing uses them.
  - `VenueConfig` has `base_url`, `token`, `use_mock` and `timeout`.
- **Deadline.** `api::middleware::request_deadline()` returns the incoming request's deadline from a task-local, or `None` outside a request.
- **Identity.** `Identity` has `id` and `role`. The raw token is dropped after verification.
- **Venue Service** (`venues` `88c214b`):
  - `GET /venues/{id}` returns the venue with `latestMapVersion`.
  - `GET /venues/{id}/map?version=N` returns a `MapVersion` with `venueId`, `version`, `createdAt`, `stage`, `zones[{id, name, outline}]` and `seats[...]`.
  - The map's `404` covers an unknown venue, a venue without a map and an unknown version alike.

## Goals / Non-Goals

**Goals**
- Venue Service is never called while the event's row is locked: the map is read first, then the edit transaction runs.
- One reusable `Resilience` helper (retries, backoff, deadline, breaker), so the Kafka-facing code of #198 can reuse its pieces.
- Tests use a stub HTTP server with Venue Service's recorded response shapes. No in-memory fake remains (ADR-011).

**Non-Goals**
- Venue time zones or names on events (open question in the contract).
- A shared breaker across instances. The breaker is per process, as ADR-008 allows ("one breaker per service").

## Decisions

### 1. `Resilience` in `src/service/resilience.rs`

```rust
pub enum Outcome<T> {
    Success(T),
    Rejected(AppError),            // not retried, not a breaker failure (4xx other than 429)
    Failure(AppError),             // not retried, a breaker failure (500, 501, an unreadable body)
    Transient { retry_after: Option<Duration> }, // retried: timeout, connection error, 429, 502-504
}

impl Resilience {
    pub fn new(service: &'static str, retry: RetryConfig, breaker: BreakerConfig) -> Self;
    pub async fn call<T, F, Fut>(&self, attempt_timeout: Duration, attempt: F) -> Result<T, AppError>
    where F: FnMut(Duration) -> Fut, Fut: Future<Output = Outcome<T>>;
}
```

**`call`:**
1. **Breaker check.**
   - Open with time left: return `ServiceUnavailable` with `retry_after` set to the remaining whole seconds, rounded up.
   - Open with no time left: become half-open and let this call be the only trial. While a trial is in flight, other calls get `503` with `Retry-After: 1`.
2. **Attempts.** For attempt `n` from 1 to `max_attempts`:
   - The timeout is `min(attempt_timeout, deadline - now)`, where the deadline comes from `request_deadline()`. Without a deadline it is just `attempt_timeout`.
   - Call `attempt(timeout)`.
   - `Success` and `Rejected` return at once and record success: a reachable service resets the failure count and closes a half-open breaker.
   - `Failure` stops the loop.
   - `Transient` continues. The wait is `max(jitter(n), retry_after)`, where `jitter(n)` is a uniform random duration in `[0, min(base * 2^n, max)]` from `rand`. If `now + wait + attempt_timeout` would pass the deadline, the loop stops; otherwise it sleeps (`tokio::time`) and goes on.
3. **Exhausted or stopped.** Record a failure. That increments the consecutive count, opens the breaker at the threshold, and reopens a half-open breaker. Return `ServiceUnavailable { retry_after: None }`, and the middleware adds `HTTP_RETRY_AFTER_SECONDS`.

**State.** The breaker is a `std::sync::Mutex<BreakerState>` (`Closed { failures }`, `Open { until }`, `HalfOpen { trial_in_flight }`). It uses `tokio::time::Instant`, so unit tests can drive time with `tokio::time::pause()`.

**Deadline in tests.** `api::middleware` gains `pub async fn with_deadline(deadline, future)`, which sets the same task-local, so client tests can run a call under a request deadline without a router.

### 2. `HttpVenueClient`

```rust
pub struct SeatMap { pub version: i32, pub zones: Vec<MapZone> }      // MapZone { id, name }
#[async_trait] pub trait VenueClient: Send + Sync {
    async fn latest_map(&self, venue_id: Uuid, token: &str) -> Result<SeatMap, AppError>;
}
```

- **Two calls, each through `Resilience::call`.** Each request uses `RequestBuilder::timeout(t)`, so one timeout covers the whole response, body included.
  1. `GET {base}/venues/{id}`:
     - `200`: parse `latestMapVersion`. If it is `0`, answer `422 "Venue {id} has no seat map yet"`.
     - `404`: `Rejected(422 "Venue {id} does not exist")`.
  2. `GET {base}/venues/{id}/map?version={latestMapVersion}`:
     - `200`: parse `{version, zones: [{id, name}]}`. `stage` and `seats` are skipped by serde without being kept.
     - `404`: `Rejected(422 "Venue {id} has no seat map yet")`.
  - Asking for the version just read, instead of the latest, keeps the two reads consistent if the owner saves a map in between.
- **Status mapping for both calls:**
  - `401`/`403`: `Rejected(503)`, logged at `error` as a configuration mismatch (ADR-008).
  - `429`, `502`–`504`, timeouts, connection errors: `Transient`, with `Retry-After` parsed as whole seconds.
  - Other `5xx`: `Failure(503)`.
  - Other `4xx`: `Rejected(503)`, logged. A `400` from Venue Service is a bug on our side, but it must not become `500`.
  - An unreadable `200` body: `Failure(503)`.
- **Token.** The organizer's token is forwarded unchanged with `bearer_auth`.

### 3. `Identity.token`

`Identity` gains `token: BearerToken`, a newtype over `String`. Its `Debug` prints `BearerToken([redacted])` and it exposes `as_str()`, so logs never show the token. `Hs256TokenVerifier::verify` fills it in.

### 4. Zone plan as a pure function

In `event_rules.rs`:
- `validate_zone_prices(&[ZonePriceRequest]) -> Result<Vec<(String, i64)>, AppError>`: every price must be greater than 0, or `422` naming the zone. Later duplicates overwrite earlier ones, and first-seen order is kept.
- `plan_venue_save(current, active_zones, venue_id, &SeatMap, &prices) -> Result<VenueWrites, AppError>`:
  - A request zone that isn't in the map: `422 "Zone {id} is not in the venue's seat map"`.
  - **Same venue** (`current.venue_id == Some(venue_id)`):
    - each active zone still in the map is updated in place, with the map's name and the request's price, or its current price when the request leaves it out
    - an active zone missing from the map is soft-deleted
    - a map zone without an active row is inserted with the request's price, or none
  - **Other venue:** every active zone is soft-deleted, and every map zone is inserted.
  - **A `Scheduled` event** must end with at least one zone and every zone priced. Otherwise `422 "every zone needs a price"` (or the no-zones message), reusing `check_schedulable`'s wording.
- `VenueWrites { venue_id, venue_map_version, soft_delete: Vec<Uuid>, update: Vec<(Uuid, String, Option<i64>)>, insert: Vec<(String, String, Option<i64>)> }` lives in the repository module, like `EventUpdate`.

### 5. Repository changes

- **`Decide` input.** It now receives the active zones (`&[event_pricing_tier::Model]`) instead of a `ZoneSummary`. Scheduling computes the summary from them with `ZoneSummary::from(&[...])`, and the venue plan needs the rows themselves.
- **`EventUpdate.venue: Option<VenueWrites>`.** The conditional `UPDATE events` also sets `venue_id` and `venue_map_version`. Only when that update returns a row are the zone writes applied, in this order:
  1. soft deletes (`deleted_at = now()`)
  2. in-place updates (`name`, `price` when given, `updated_at = now()`)
  3. inserts
  Soft deletes go first, so a re-added `venue_zone_id` can never collide with the partial unique index.
- **Publication and outbox.** They run after the zone writes, so an `EventUpdated` payload carries the new zones.

### 6. Service and handler

`EventService::new` gains `venue_client: Arc<dyn VenueClient>`. `set_venue(caller, id, SetVenueRequest)` then:
1. Calls `require_organizer` (`403`).
2. Runs `validate_zone_prices`, so `422` comes before any outgoing call.
3. Pre-reads with `find_by_id`. Missing, or another organizer's event: `404`. `Scheduled` with `sale_starts_at <= now`: `409`. This avoids calling Venue Service for a request that can only fail. The transaction checks the lock again by the database clock.
4. Calls `venue_client.latest_map(venue_id, caller.token.as_str())`.
5. Calls `edit(caller, id, decide)`, where `decide` runs `plan_venue_save`.

`SetVenueRequest { venue_id: Uuid, zones: Vec<ZonePriceRequest { venue_zone_id: String, price: i64 }> }` uses `deny_unknown_fields`, so a zone `name` gets `400`. The handler is `PUT /:id/venue`.

### 7. Configuration and wiring

- `VenueConfig` drops `token` and `use_mock`. `MOCK_VENUE_SERVICE` and `VENUE_SERVICE_TOKEN` are no longer read; a deployment that still sets them is unaffected.
- `main.rs` builds `HttpVenueClient::new(base_url, timeout, Resilience::new("venue-service", retry, breaker))`.
- `tests/common` builds the same thing against a stub URL. The default URL is unreachable for tests that never call Venue Service.

### 8. Tests

- **`tests/common/venue_stub.rs`.** An axum server on `127.0.0.1:0` with shared state:
  - venues by id, each with `latestMapVersion`
  - maps by `(venue_id, version)`
  - a scripted queue of failure answers per path (status, `Retry-After`, delay)
  - a log of received requests with their `Authorization` header
- **`tests/fixtures/venue/`.** `venue.json` follows Venue Service's `GET /venues/{id}` example in `docs/api.md`. `map-v1.json` is its `tests/fixtures/maps/valid-v1.json` (MIT), wrapped as a `MapVersion`, with zones `z-floor`, `z-balcony` and `z-box`.
- **`tests/venue_client_test.rs`** covers the `venue-client` and `outgoing-call-resilience` scenarios at the client level:
  - retry then success, exhausted retries
  - no retry on `404`, `401`/`403` not retried
  - `Retry-After` respected
  - deadline cut, with `with_deadline`
  - breaker opens and gives `Retry-After`
  - the 50,000-seat map within 2000 ms (generated JSON)
- **Unit tests in `resilience.rs`** use paused time for the breaker transitions (trial success, trial failure, 4xx not counted) and check the backoff caps.
- **`tests/venue_pricing_test.rs`** covers each `venue-pricing` scenario through the router, the database and the stub.

## Risks / Trade-offs

- [Venue Service saves a new map between the read and the edit transaction] → The event records the version it actually read, which is consistent with its zones. The next save picks up the new map.
- [A per-process breaker opens at different times on different instances] → That's accepted by ADR-008, and each instance protects itself.
- [The 50,000-seat test runs against a local server] → It proves parsing and transfer fit the default timeout, but not network latency to the real service. The contract's open question stays open for a real measurement.
- [Removing `MOCK_VENUE_SERVICE` means local development needs a Venue Service to save venues] → The ticket asks for it (ADR-011). Every other endpoint still works without it.

## Migration Plan

No schema change. Set `VENUE_SERVICE_URL` to the real Venue Service in every environment, with the same `JWT_SECRET`, and drop `MOCK_VENUE_SERVICE` and `VENUE_SERVICE_TOKEN` from the Shrine manifest. Rolling back to the #196 image loses `PUT /venue`; the zones it saved stay valid.
