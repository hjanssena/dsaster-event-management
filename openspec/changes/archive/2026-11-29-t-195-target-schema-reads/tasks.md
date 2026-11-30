# Tasks

Each task is one commit, in the message given. Each task's tests must pass before its commit. The merged changes were archived in `c7d9eec` (`chore(T-195): archive merged OpenSpec changes`) before this change was proposed. This change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Schema

- [x] 1.1 Add `src/migration/m20261130_000001_target_event_schema.rs`, register it, and enable `sea-orm`'s `postgres-array` feature (design §1).
  - In the same commit, rebuild `event` and `event_pricing_tier` (design §2), delete `event_schedule`, `event_sale`, `event_media` and `event_seat`, and do the code-level cleanup the build needs:
    - remove `POST`/`PATCH`, the legacy service methods, the legacy repository writes and reads, `MockEventRepository` and the legacy DTOs
    - drop the `VenueClient` from `EventService` and `main.rs`
    - remove the now unused `rust_decimal` dependency, with `sea-orm`'s `with-rust_decimal` and utoipa's `decimal` features (prices are `i64`, ADR-005)
    - land the new DTOs, `EventService` (visibility and pagination) and the `GET /`, `GET /mine` and `GET /:id` handlers on repository queries that return empty results, replaced in 2.1 and 3.1; regenerate `openapi.yml`
  - Delete the legacy tests in `tests/event_api_test.rs` and `tests/event_service_test.rs` that need the removed code. Keep the OpenAPI, Swagger, alias, `parse_request_time` and page-size tests, marked for 2.1 where they need data.
  - Move the T-194 migration tests out of `tests/auth_test.rs`, and move its `401`/`403`/anonymous tests from `POST`/`PATCH` to `GET /mine` and the public reads. 3.1 adds the tests that need stored events.
  - Add `tests/storage_test.rs` with one test per `event-storage` scenario:
    - migrated tables present and legacy tables absent
    - rollback recreates the initial tables empty and re-applying succeeds
    - zero price and `EUR` rejected
    - duplicate active zone rejected, re-adding after soft delete accepted, `z pit` rejected
    - incomplete `Scheduled`, published `Draft`, window after the show, and venue without map version each rejected
    - defaults applied
  - Commit `feat(T-195): migrate to the target event schema`.

## 2. Public reads

- [x] 2.1 Implement `list_published` and `find_by_id` (design §3), `EventService::list_events` and `get_event` with owner visibility (design §4), and the DTOs and the `GET /` and `GET /:id` handlers (design §5). Add `tests/common/fixtures.rs` (design §6).
  - Update the utoipa annotations and `ApiDoc` schemas, and regenerate `openapi.yml`.
  - Verify with database tests in `tests/event_api_test.rs`, one per scenario of these `event-reads` requirements:
    - "Public list shows upcoming published events"
    - "Public list filters", including `venue_id=abc` → `400`
    - "Public list item shape"
    - "List pages run a fixed number of queries" (metric callback, 1 vs 15 events)
    - "Paginated envelope"
    - "Published event readable by anyone"
    - "Unpublished event readable only by its owner"
    - "Event object shape"
    - "Event authoring endpoints absent" (`POST /` and `PATCH /{id}` → `405`)
  - Move the page-size tests in `tests/event_service_test.rs` to the database (default 7, max 50 clamps 500, page 0 becomes 1).
  - Commit `feat(T-195): serve published events and owner-only reads`.

## 3. Organizer list

- [x] 3.1 Implement `list_by_organizer`, `EventService::list_my_events`, `MyEventsQuery`, `MyEventSummaryDto` and the `GET /mine` handler (design §3–§5). This replaces 1.1's temporary handler. Update utoipa and regenerate `openapi.yml`.
  - Verify with database tests for the "Organizer's own list" scenarios (any state, ordering, other organizers excluded, `status=Draft`, `status=Published` → `400`).
  - Rewrite `tests/auth_test.rs` against `GET /mine` and the owner read, one test per `authentication` scenario:
    - "Organizer endpoints require a verified HS256 token", including every `rejected_tokens()` case
    - "No mock tokens in any environment"
    - "Tokens are verified locally"
    - "Caller identity comes only from the token" (`?organizer_id=` is ignored)
    - "Organizer role required" (`VENUE_OWNER` → `403`, `organizer` → `200`)
    - "Other organizers' events are hidden"
    - "Public endpoints treat bad tokens as anonymous"
    - the `MaybeAuthenticated` route test
  - Commit `feat(T-195): list the organizer's own events`.

## 4. Error tests and docs

- [x] 4.1 Move the ADR-010 JSON-body tests (invalid JSON, wrong type, missing field, missing `Content-Type`) to a test-only `POST` route using `ApiJson` in `tests/foundation_test.rs`, wrapped in `api::middleware::apply` (design §6). Verify each gets `400` with a JSON body.
  - Update the Swagger description in `src/openapi.rs`:
    - the reads and `GET /mine`
    - how to get a token
    - remove the create-event walkthrough
  - Regenerate `openapi.yml`.
  - Update AGENTS.md:
    - layout (model files)
    - the testing section (event tests on the database, `fixtures.rs`, `storage_test.rs`, no mock repository)
    - code conventions (no `Mock*` repository left)
    - variable statuses: `MOCK_VENUE_SERVICE`, `VENUE_SERVICE_URL`, `VENUE_SERVICE_TOKEN` and `VENUE_SERVICE_TIMEOUT_MS` become "Read, not used yet"
  - Commit `docs(T-195): document the read endpoints and database tests`.

## 5. Integration checks

- [x] 5.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` running and `TEST_DATABASE_URL` set. Run `openspec validate t-195-target-schema-reads --strict`. Then confirm:
  - `openapi.yml` matches `cargo run --bin generate_openapi` with no diff
  - `grep -rn "MockEventRepository\|event_schedule\|event_sale\|event_media\|event_seat\|rust_decimal" src tests` finds nothing outside the migrations
  - only the files listed in proposal.md (Impact) changed
  - Start the service on an empty database and check that it migrates, `GET /api/v1/events` returns an empty page, and `POST /api/v1/events` gets `405`.
  - Record the results in `validation.md` and mark the tasks done.
  - Commit `chore(T-195): record read endpoint validation`.
