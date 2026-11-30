# T-197: Price venue zones from Venue Service with retries and a circuit breaker

## Why

Since #196, an organizer can build a draft but can't give it a venue. Scheduling (C4) needs a venue with every zone priced, so the service answers `422 "a venue is required to schedule"` to every real event. Venue Service has served zones in versioned seat maps since 2026-11-27 ([contract](../../../docs/event-propagation/contract-event-service.md#venue-service)).

The current `HttpVenueClient` only checks that a venue exists. It sends a fixed `VENUE_SERVICE_TOKEN`, has no retries or circuit breaker, and turns every failure into `500`. That breaks ADR-008, which says a Venue Service outage must give `503` with `Retry-After`. `MockVenueClient` is the last in-memory fake (ADR-011).

## What Changes

- **`PUT /api/v1/events/{id}/venue` (C2, ADR-001):**
  - The body is `venue_id` and `zones: [{venue_zone_id, price}]`, with `price` required in each entry.
  - Every save reads the venue and its latest seat map from Venue Service again, records the map's version as `venue_map_version`, and snapshots its zones (contract, "Saving the venue").
  - **Same venue:**
    - a zone in the request takes its price
    - a zone left out keeps its price
    - a zone no longer in the map is soft-deleted
    - a new zone starts without a price
  - **New venue:** every previous zone is soft-deleted, and the new venue's zones are inserted.
  - Zone names always come from the map. A zone listed twice takes its last entry.
  - These get `422`: a price that isn't greater than 0, an unknown venue, a venue without a seat map, a zone that isn't in the map, and a `Scheduled` event left with an unpriced zone.
  - The save goes through #196's edit path: sale lock (`409`), one version increment, publication, and `EventUpdated` when the event is public.
- **Venue Service client:**
  - It forwards the organizer's own bearer token, which `ORGANIZER` may use for both reads. Each attempt is limited to `VENUE_SERVICE_TIMEOUT_MS`.
  - Retries: timeouts, connection errors, `429` and `502`–`504` are retried with exponential backoff and full jitter, within `RETRY_*` and the incoming request's deadline. A `Retry-After` from Venue Service is respected. Other `4xx` responses are not retried.
  - Circuit breaker: one per process. It opens after `CIRCUIT_BREAKER_FAILURE_THRESHOLD` consecutive failed calls and allows one trial call after `CIRCUIT_BREAKER_OPEN_SECONDS`. 4xx responses other than `429` don't count as failures.
  - Exhausted retries, a Venue `401`/`403` (logged as a configuration error) and an open breaker all give `503` with `Retry-After`. An open breaker sends its remaining open time.
- **Identity carries the token:** `Identity` keeps the verified bearer token so the service can forward it. Its `Debug` output redacts the token.
- **BREAKING (configuration):** `MOCK_VENUE_SERVICE` and `VENUE_SERVICE_TOKEN` are no longer read. `MockVenueClient` and `verify_venue_exists` are removed. Local development needs a reachable Venue Service to save venues.
- **Large maps:** a test checks that a 50,000-seat map is read and parsed within the default `VENUE_SERVICE_TIMEOUT_MS` (2000 ms) from a local server. That's the open question in the contract.

## Capabilities

### New Capabilities

- `venue-pricing`: `PUT /api/v1/events/{id}/venue`, covering how a venue and its zone prices are saved, re-read and soft-deleted, and which requests are rejected.
- `outgoing-call-resilience`: per-attempt timeouts, retries with backoff and jitter within the request deadline, the circuit breaker, and how a failing dependency becomes `503` with `Retry-After`.

### Modified Capabilities

- `venue-client`: both current requirements are removed. They describe `verify_venue_exists` and a configured token, which this change replaces. New requirements cover reading the venue and its seat map with the forwarded token, and mapping each Venue Service answer.
- `service-configuration`: the "Venue Service calls use the configured timeout" requirement now says the limit is per attempt.

## Impact

- **Code:**
  - Changed:
    - `src/service/venue_client.rs`, rewritten: `VenueClient` with `latest_map`, `HttpVenueClient`, and a `Resilience` helper with the breaker
    - `src/service/event_rules.rs` (zone sync rules)
    - `src/service/event_srv.rs` (`set_venue`, venue client wiring)
    - `src/service/token_verifier.rs` (`Identity.token`)
    - `src/repository/event_repo.rs` (the decide closure receives the active zones; zone writes)
    - `src/api/event_api.rs`, `src/model/dtos.rs` (`SetVenueRequest`)
    - `src/config.rs` (drop `use_mock` and `token`)
    - `src/main.rs`, `src/openapi.rs`, `openapi.yml`
  - New: `src/service/resilience.rs`.
- **Tests:**
  - New: `tests/venue_pricing_test.rs`, and `tests/fixtures/venue/` with recorded Venue Service responses. The map is Venue Service's own `tests/fixtures/maps/valid-v1.json` (MIT), wrapped as a `MapVersion`.
  - Rewritten: `tests/venue_client_test.rs`, against a stub HTTP server that serves the recorded responses.
  - Changed: `tests/common/mod.rs` (stub server, venue client wiring), `tests/auth_test.rs`, `tests/publication_test.rs`.
- **Crates:** `rand` 0.8 becomes a direct dependency for full jitter. `sqlx-postgres` already builds it, so no new crate enters the build.
- **Docs:**
  - AGENTS.md: remove `MOCK_VENUE_SERVICE` and `VENUE_SERVICE_TOKEN` from the variable table, and mark `VENUE_SERVICE_*`, `RETRY_*` and `CIRCUIT_BREAKER_*` as Implemented.
  - `.env.example`, README and the Swagger description.
- **Deployment (outside this repo):**
  - The Shrine manifest sets `MOCK_VENUE_SERVICE: "true"` today. It must instead set `VENUE_SERVICE_URL` to Venue Service's address, or saving venues fails with `503`.
  - Venue Service must accept the same `JWT_SECRET`.
