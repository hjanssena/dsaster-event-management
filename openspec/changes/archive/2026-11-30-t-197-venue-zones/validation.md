# Validation: T-197 venue zones, retries and circuit breaker

Run on 2026-11-30 on branch `feat_T-197_venue_zones`, against PostgreSQL 15 in a local container (`TEST_DATABASE_URL=postgres://usuario:password@localhost:55433/postgres`).

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo lint` | Pass, no warnings |
| `cargo test` | 245 passed, 0 failed, in two full runs with `--no-fail-fast`. New tests:<br>- 13 in `resilience.rs` and 7 venue-plan tests in `event_rules.rs`<br>- 16 in `venue_client_test.rs`<br>- 17 in `venue_pricing_test.rs` |
| `openspec validate t-197-venue-zones --strict` | Valid |
| `openapi.yml` against `cargo run --bin generate_openapi` | No diff |
| `MockVenueClient`, `MOCK_VENUE_SERVICE`, `VENUE_SERVICE_TOKEN` or `verify_venue_exists` left in `src` or `tests` | None |
| New packages in `Cargo.lock` | None. `rand` 0.8 was already built through `sqlx-postgres` and only becomes a direct dependency. |
| Changed files against proposal.md (Impact) | Match, with these differences:<br>- `src/api/middleware.rs` also changed (`with_deadline`, design §1).<br>- `tests/foundation_test.rs` kept its Venue timeout test, adapted to the new client, instead of moving it.<br>- `tests/event_service_test.rs` changed for the new `EventService::new` parameter.<br>- `tests/publication_test.rs` didn't need changes: the `EventUpdated` scenario of a venue save is covered in `venue_pricing_test.rs`. |
| 50,000-seat map | Read and parsed within the 2000 ms default from a local stub (`map_at_the_size_limit_is_read_within_the_default_timeout`). Network latency to the real Venue Service isn't measured, so the contract's open question stays open. |
| Live service on an empty database, `VENUE_SERVICE_URL=http://127.0.0.1:9` (closed port), `dev_token` token | Create a draft: `201`.<br>`PUT /venue`: `503` with `Retry-After: 2` and a JSON error, after 408 ms. The log shows 3 failed attempts (`RETRY_MAX_ATTEMPTS`).<br>`PUT /venue` with a price of `0`: `422`, without calling Venue Service. |
