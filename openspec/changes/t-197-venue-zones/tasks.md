# Tasks

Each task is one commit, in the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Resilience and identity

- [x] 1.1 Add `rand` 0.8 as a direct dependency and `src/service/resilience.rs` with `Outcome` and `Resilience::call` (design §1).
  - Add `api::middleware::with_deadline`.
  - Add `Identity.token: BearerToken` with redacted `Debug`, filled in by the verifier (design §3).
  - Remove `use_mock` and `token` from `VenueConfig` (design §7), along with their config tests.
  - Verify with unit tests:
    - `resilience.rs`: success first try, retry then success, `Rejected` not retried, `Failure` not retried, exhausted gives `503` with no `Retry-After`, waits within the cap (base 100, max 300), `Retry-After` used as a minimum, stop before the deadline
    - breaker, with paused time: opens at the threshold with the remaining seconds as `Retry-After`, trial success closes, trial failure reopens, 4xx doesn't count, a second call during the trial gets `503`
    - `token_verifier.rs`: the verified `Identity` carries the token, and its `Debug` hides it
  - Commit `feat(T-197): add retries and a circuit breaker for outgoing calls`.

## 2. Venue Service client

- [x] 2.1 Rewrite `src/service/venue_client.rs`: the `VenueClient::latest_map` trait, `SeatMap`, and `HttpVenueClient` on top of `Resilience`, with per-attempt timeouts (design §2). Remove `MockVenueClient` and `verify_venue_exists`.
  - Add `tests/common/venue_stub.rs` and `tests/fixtures/venue/` (design §8).
  - Rewrite `tests/venue_client_test.rs`, with one test per scenario:
    - `venue-client`: seat map with the forwarded token, unknown venue, no map (both forms), `401`/`403` → `503` not retried, 50,000-seat map
    - `outgoing-call-resilience`: retry then success, no retry on a client error, waits within the cap, `Retry-After` respected, deadline too close, exhausted → `503`, breaker opens, trial closes, trial fails, client errors keep it closed
    - `service-configuration`: a slow answer is cut at the per-attempt timeout
  - Commit `feat(T-197): read seat maps from Venue Service`.

## 3. Saving the venue

- [x] 3.1 Add `validate_zone_prices` and `plan_venue_save` to `event_rules.rs`, with unit tests for each branch: same venue, new venue, left out, removed, renamed, duplicate last wins, not in map, price ≤ 0, scheduled left unpriced (design §4).
  - Change `Decide` to receive the active zones, and add `EventUpdate.venue` with the zone writes (design §5).
  - Add `SetVenueRequest`, `EventService::set_venue` with the pre-read, and the `PUT /:id/venue` handler (design §6). Wire the venue client through `EventService::new`, `main.rs` and `tests/common`.
  - Update utoipa and regenerate `openapi.yml`.
  - Verify with `tests/venue_pricing_test.rs` (router, database and stub), one test per `venue-pricing` scenario:
    - first venue, saved again after a new map version
    - zone left out, removed, renamed
    - venue changed
    - duplicate zones
    - each rejected save; a zone `name` gets `400`
    - after sales opened, on a published event (`EventUpdated` with the new price), price then schedule
    - plus Venue Service down gives `503` with `Retry-After`
  - In `tests/auth_test.rs`, add `PUT /venue` to the `403`/`404` checks.
  - Commit `feat(T-197): save the venue and price its zones`.

## 4. Docs

- [x] 4.1 Update AGENTS.md:
  - remove the `MOCK_VENUE_SERVICE` and `VENUE_SERVICE_TOKEN` rows; mark `VENUE_SERVICE_URL`, `VENUE_SERVICE_TIMEOUT_MS`, `RETRY_*` and `CIRCUIT_BREAKER_*` as Implemented
  - code conventions: no mock left, the resiliency helper
  - testing section: the venue stub and fixtures
  - Update `.env.example` and README (drop both variables; saving a venue needs a Venue Service).
  - Add the venue step and its `503` to the Swagger description, and regenerate `openapi.yml`.
  - Commit `docs(T-197): document venue pricing and outgoing call resilience`.

## 5. Integration checks

- [ ] 5.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` running and `TEST_DATABASE_URL` set. Run `openspec validate t-197-venue-zones --strict`. Confirm:
  - `openapi.yml` matches `cargo run --bin generate_openapi`
  - `grep -rn "MockVenueClient\|MOCK_VENUE_SERVICE\|VENUE_SERVICE_TOKEN\|verify_venue_exists" src tests` finds nothing
  - only the files in proposal.md (Impact) changed
  - Start the service on an empty database with `VENUE_SERVICE_URL` pointing at a closed port, create a draft with a `dev_token` token, and check that `PUT /venue` gets `503` with `Retry-After` within `HTTP_REQUEST_TIMEOUT_MS`.
  - Record the results in `validation.md` and mark the tasks done.
  - Commit `chore(T-197): record venue pricing validation`.
