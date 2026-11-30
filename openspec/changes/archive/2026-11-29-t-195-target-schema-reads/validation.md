# Validation: T-195 target data model and read endpoints

Run on 2026-11-29 on branch `feat_T-195_target_schema_reads`, against PostgreSQL 15 in a local container (`TEST_DATABASE_URL=postgres://usuario:password@localhost:55433/postgres`).

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo lint` | Pass, no warnings |
| `cargo test` | 125 passed, 0 failed:<br>- 37 lib unit, 4 `dev_token`<br>- 13 `auth_test`, 25 `event_api_test`, 7 `event_service_test`<br>- 24 `foundation_test`, 13 `storage_test`, 2 `venue_client_test` |
| `openspec validate t-195-target-schema-reads --strict` | Valid |
| `openapi.yml` against `cargo run --bin generate_openapi` | No diff |
| Legacy names in `src` and `tests` outside the migrations | Only in `tests/storage_test.rs`. Those tests assert that the legacy tables are gone after migrating and come back on rollback. |
| Changed files against proposal.md (Impact) | Match. Also changed: `Cargo.lock` (the `rust_decimal` removal and `postgres-array`) and the archive of the four merged changes from `c7d9eec`, which created the main specs in `openspec/specs/`. |
| Live service on an empty database | It ran every migration at startup, leaving only `events`, `event_pricing_tiers`, `outbox`, `idempotency_keys` and `seaql_migrations`.<br>- `GET /api/v1/events`: an empty page (`total_pages` 0).<br>- `GET /api/v1/events/mine` with a `dev_token` token: `200`.<br>- `POST /api/v1/events`: `405`. |

## Deviations from the task list

- **Code moved into task 1.1.** The new DTOs, `EventService` and the three read handlers landed in task 1.1, on repository queries that returned empty results. Removing the legacy code left nothing for the routes to call otherwise. Tasks 2.1 and 3.1 then replaced those queries and added their tests, as planned. Task 1.1's text in `tasks.md` was updated to say so.
- **Auth tests split across tasks.** `tests/auth_test.rs` moved to `GET /mine` and the public reads in task 1.1. Task 3.1 added the tests that need stored events: "Caller identity comes only from the token" and "Other organizers' events are hidden". It also made the anonymous-token tests use a published event and a draft.
